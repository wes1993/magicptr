//! Forward the LG Magic Remote pointer to an Android box as mouse hover, clicks and scrolling.
//!
//! Runs as root on the TV. While the box's HDMI input is in the foreground it takes over the
//! remote's evdev node and injects pointer input on the box through a helper it installs and
//! runs there over ADB (see helper/). The TV still gets everything but the click, the wheel
//! and Home, passed on through the device of another remote slot, so its cursor keeps working
//! without its own UI reacting.

mod adb;

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use adb::Adb;
use rsa::RsaPrivateKey;

const USAGE: &str = "usage: magicptr BOX_HOST[:PORT] WEBOS_APP_ID [KEY_FILE]
  BOX_HOST[:PORT]  the box's ADB endpoint, e.g. 192.168.1.50 (port 5555 unless given)
  WEBOS_APP_ID     the TV input the box is on, e.g. com.webos.app.hdmi3
  KEY_FILE         where to keep the key the box trusts (default: adbkey next to this program)";

static HELPER_DEX: &[u8] = include_bytes!("../helper/magicptr.dex");
const HELPER_PATH: &str = "/data/local/tmp/magicptr.dex";
/// Ends helpers left behind by connections that died without the box noticing (anchored, so the
/// pattern does not match the shell running this), then prints the box's screen size ahead of
/// the helper's `ready`.
const HELPER_COMMAND: &str =
    "exec:pkill -f '^app_process / MagicPtr'; wm size; CLASSPATH=/data/local/tmp/magicptr.dex exec app_process / MagicPtr";

const RETRY_DELAY: Duration = Duration::from_secs(5);
/// Time constant with which a wheel notch is spread into a smooth scroll.
const WHEEL_GLIDE: f64 = 0.07;
const FRAME: Duration = Duration::from_millis(16);
/// Holding Home this long opens the TV's home instead of the box's.
const HOME_HOLD: Duration = Duration::from_millis(500);
/// The main loop turns at least once a second; if it has not for this long, it is stuck.
const STUCK_AFTER: Duration = Duration::from_secs(4);

const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const BTN_LEFT: u16 = 0x110;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
/// Enter, up, left, right, down: these hide the TV's cursor.
const DPAD_KEYS: [u16; 5] = [28, 103, 105, 106, 108];
const LG_HOME: u16 = 0x305;
/// The menu (gear) key: it opens the TV's quick menu over whatever is in front.
const LG_MENU: u16 = 139;
/// The back key, in the kernel's code and in the one this remote sends.
const LG_BACK: [u16; 2] = [158, 0x19c];
/// The exit key, another way out of the TV's UI.
const LG_EXIT: u16 = 174;
/// Sent by the TV itself when its cursor fades out.
const LG_CURSOR_HIDDEN: u16 = 0x4af;
const ANDROID_HOME: u32 = 3; // KeyEvent.KEYCODE_HOME
const ANDROID_DPAD_CENTER: u32 = 23; // KeyEvent.KEYCODE_DPAD_CENTER

const EVIOCGRAB: u32 = 0x4004_4590;
const EVIOCGABS: u32 = 0x8018_4540;
/// The kernel's input_event as this process sees it: a timeval, then type, code and value.
const EVENT_SIZE: usize = 2 * std::mem::size_of::<usize>() + 8;

/// The foreground watcher's process, for the watchdog to end before it restarts us.
static WATCHER: AtomicI32 = AtomicI32::new(0);

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        println!("{} {}", $crate::clock(), format!($($arg)*))
    };
}

pub fn clock() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

fn event(kind: u16, code: u16, value: i32) -> [u8; EVENT_SIZE] {
    let mut bytes = [0; EVENT_SIZE];
    bytes[EVENT_SIZE - 8..EVENT_SIZE - 6].copy_from_slice(&kind.to_ne_bytes());
    bytes[EVENT_SIZE - 6..EVENT_SIZE - 4].copy_from_slice(&code.to_ne_bytes());
    bytes[EVENT_SIZE - 4..].copy_from_slice(&value.to_ne_bytes());
    bytes
}

/// The pointer on the box, driven through the helper running there.
struct Pointer {
    address: String,
    key: Arc<RsaPrivateKey>,
    adb: Option<Adb>,
    wanted: bool,
    /// Set while a background thread is connecting, so a slow box never stalls the remote.
    connecting: Option<Receiver<io::Result<Adb>>>,
    ready: bool,
    retry_at: Instant,
    pressed: bool,
    /// Position in the remote's coordinates, and the extent of those and of the box's screen.
    position: (i32, i32),
    remote_size: (i32, i32),
    box_size: (i32, i32),
}

impl Pointer {
    fn connect(&mut self) {
        self.wanted = true;
        if let Some(result) = self.connecting.as_ref().and_then(|connecting| connecting.try_recv().ok()) {
            self.connecting = None;
            match result {
                Ok(adb) => {
                    self.adb = Some(adb);
                    log!("connected to box");
                }
                Err(e) => {
                    log!("cannot reach box: {e}");
                    self.retry_at = Instant::now() + RETRY_DELAY;
                }
            }
        }
        if self.adb.is_none() && self.connecting.is_none() && Instant::now() >= self.retry_at {
            let (sender, receiver): (Sender<io::Result<Adb>>, _) = mpsc::channel();
            let (address, key) = (self.address.clone(), self.key.clone());
            thread::spawn(move || {
                let connected = Adb::connect(&address, &key).and_then(|mut adb| {
                    adb.push(HELPER_PATH, HELPER_DEX)?;
                    adb.open(HELPER_COMMAND)?;
                    Ok(adb)
                });
                let _ = sender.send(connected);
            });
            self.connecting = Some(receiver);
        }
    }

    fn disconnect(&mut self) {
        self.wanted = false;
        self.connecting = None;
        self.drop_connection("");
    }

    fn drop_connection(&mut self, reason: &str) {
        if self.adb.take().is_some() {
            self.ready = false;
            self.pressed = false;
            log!("disconnected from box{}{reason}", if reason.is_empty() { "" } else { ": " });
        }
    }

    fn guarded<T>(&mut self, result: io::Result<T>) -> Option<T> {
        result
            .map_err(|e| {
                self.drop_connection(&e.to_string());
                self.retry_at = Instant::now() + RETRY_DELAY;
            })
            .ok()
    }

    /// Handles what the box sent, if anything: the screen size from `wm size`, then the helper's `ready`.
    fn pump(&mut self, readable: bool) {
        let Some(adb) = self.adb.as_mut() else { return };
        let pumped = if readable { adb.pump() } else { Ok(Vec::new()) };
        let checked = adb.check();
        for line in self.guarded(pumped.and_then(|lines| checked.map(|_| lines))).unwrap_or_default() {
            let size = line.rsplit(' ').next().and_then(|size| size.split_once('x'));
            if line == "ready" {
                self.ready = true;
            } else if let Some((Ok(width), Ok(height))) = size.map(|(width, height)| (width.parse(), height.parse())) {
                self.box_size = (width, height); // an override size, if any, comes last
            } else {
                log!("box: {line}");
            }
        }
    }

    fn send(&mut self, line: String, replaceable: bool) -> bool {
        if !self.ready {
            return false;
        }
        let Some(adb) = self.adb.as_mut() else { return false };
        let written = adb.write(line, replaceable);
        self.guarded(written).is_some()
    }

    /// The position on the box's screen.
    fn target(&self) -> (i32, i32) {
        let scale = |value: i32, from: i32, to: i32| (value * to / from.max(1)).clamp(0, to - 1);
        (scale(self.position.0, self.remote_size.0, self.box_size.0), scale(self.position.1, self.remote_size.1, self.box_size.1))
    }

    fn point(&mut self) {
        let (x, y) = self.target();
        self.send(format!("{} {x} {y}", if self.pressed { "move" } else { "hover" }), true);
    }

    fn press(&mut self) {
        if !self.pressed {
            let (x, y) = self.target();
            self.pressed = self.send(format!("down {x} {y}"), false);
        }
    }

    fn release(&mut self) {
        if self.pressed {
            let (x, y) = self.target();
            self.send(format!("up {x} {y}"), false);
            self.pressed = false;
        }
    }

    fn leave(&mut self) {
        self.release();
        self.send("leave".into(), false);
    }

    fn scroll(&mut self, notches: f64) {
        let (x, y) = self.target();
        self.send(format!("scroll {x} {y} {notches:.3}"), false);
    }

    fn tap_key(&mut self, code: u32) {
        self.send(format!("key {code}"), false);
    }
}

/// Event nodes of the Magic Remote receivers: the ones with absolute axes and a mouse handler.
fn pointer_devices() -> io::Result<Vec<String>> {
    Ok(fs::read_to_string("/proc/bus/input/devices")?
        .split("\n\n")
        .filter(|block| block.contains("B: ABS=") && block.contains("mouse"))
        .flat_map(|block| block.split_whitespace().filter(|word| word.starts_with("event")))
        .map(|node| format!("/dev/input/{node}"))
        .collect())
}

fn axis_maximum(device: &File, axis: u16) -> i32 {
    let mut info = [0i32; 6];
    unsafe { libc::ioctl(device.as_raw_fd(), (EVIOCGABS + axis as u32) as _, info.as_mut_ptr()) };
    info[2]
}

fn grab(device: &File, wanted: bool) -> bool {
    unsafe { libc::ioctl(device.as_raw_fd(), EVIOCGRAB as _, wanted as libc::c_int) == 0 }
}

/// Hands `events` to the TV as if they came from the remote on `slot`.
fn feed(mut slot: &File, events: &[u8]) -> io::Result<()> {
    slot.write_all(events)?;
    // They come straight back to us as that slot's input; drop them, so that anything read
    // from it later is known to be a real remote.
    while slot.read(&mut [0; EVENT_SIZE * 64]).is_ok() {}
    Ok(())
}

/// Restarts the program if the main loop stops turning, which also lets go of the remote: a
/// fault here must never leave the TV without it.
fn watch_main_loop(turns: Arc<AtomicU64>) {
    thread::spawn(move || {
        let mut seen = (turns.load(Ordering::Relaxed), Instant::now());
        loop {
            thread::sleep(Duration::from_secs(1));
            let now = turns.load(Ordering::Relaxed);
            if now != seen.0 {
                seen = (now, Instant::now());
            } else if seen.1.elapsed() > STUCK_AFTER {
                log!("stuck, restarting");
                let watcher = WATCHER.load(Ordering::Relaxed);
                unsafe { libc::kill(watcher, libc::SIGTERM) };
                unsafe { libc::waitpid(watcher, std::ptr::null_mut(), 0) };
                let mut args = std::env::args_os();
                let failed = Command::new("/proc/self/exe").arg0(args.next().unwrap_or_default()).args(args).exec();
                log!("cannot restart: {failed}");
                std::process::exit(1);
            }
        }
    });
}

/// Follows which apps the TV has in the foreground, one JSON line per change on its stdout.
fn watch_foreground() -> io::Result<Child> {
    let mut command = Command::new("luna-send");
    command
        .args(["-i", "luna://com.webos.applicationManager/getForegroundAppInfo", r#"{"subscribe":true,"extraInfo":true}"#])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    // Have it die with us, however we go, so restarts do not pile watchers up.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        })
    };
    let child = command.spawn()?;
    WATCHER.store(child.id() as i32, Ordering::Relaxed);
    Ok(child)
}

fn app_ids(line: &str) -> Vec<&str> {
    line.split(r#""appId":""#).skip(1).filter_map(|rest| rest.split('"').next()).collect()
}

/// Asks what the TV draws over the current app: the home screen reports `"currentState":
/// "home"`, nothing on top `"none"`. The home does not change the foreground app, so this is
/// what tells it apart from the box's input. The service sends no notifications, hence asking
/// again instead of subscribing; luna-send prints the reply with `-i` and is then killed.
fn current_state() -> Option<String> {
    let mut command = Command::new("luna-send");
    command
        .args(["-i", "-f", "luna://com.webos.surfacemanager/getCurrentState", "{}"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let mut reader = io::BufReader::new(child.stdout.take()?);
    let mut found = None;
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
        let rest = line.split(r#""currentState":"#).nth(1);
        if let Some(rest) = rest {
            let value = rest.split(',').next().unwrap_or(rest).trim().trim_matches('"');
            found = Some(value.to_string());
            break;
        }
        line.clear();
    }
    let _ = child.kill();
    let _ = child.wait();
    found
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !(2..=3).contains(&args.len()) {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let address = if args[0].contains(':') { args[0].clone() } else { format!("{}:5555", args[0]) };
    let app = args[1].as_str();
    let key_file = args.get(2).map(PathBuf::from).unwrap_or(std::env::current_exe()?.with_file_name("adbkey"));
    let key = Arc::new(adb::load_or_create_key(&key_file)?);

    // The TV has one such device per remote slot and its compositor reads them all. We hold the
    // one the remote is on, and use another as the way back in for what the TV should still see.
    let slots = pointer_devices()?
        .iter()
        .map(|node| OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(node))
        .collect::<io::Result<Vec<File>>>()?;
    if slots.len() < 2 {
        return Err(io::Error::new(io::ErrorKind::NotFound, "expected at least two Magic Remote input devices"));
    }
    let (mut remote, mut sink) = (0, 1);
    let mut grabbed = false;

    let mut pointer = Pointer {
        address,
        key,
        adb: None,
        wanted: false,
        connecting: None,
        ready: false,
        retry_at: Instant::now(),
        pressed: false,
        position: (0, 0),
        remote_size: (axis_maximum(&slots[0], ABS_X), axis_maximum(&slots[0], ABS_Y)),
        box_size: (1920, 1080),
    };

    let mut luna = watch_foreground()?;
    let mut luna_buf = Vec::new();
    let mut active = false;
    let mut wheel_left = 0.0; // notches the wheel turned that are still to be scrolled
    let mut wheel_stepped = Instant::now();
    let mut home_at: Option<Instant> = None; // when Home went down, while undecided between box and TV
    // The TV's own UI (home, menus) can open over the box's input without the input app leaving
    // the foreground. Keys and pointer belong to the TV while it is up.
    let mut tv_ui: Option<String> = None; // the TV's own UI on top, by getCurrentState name
    let mut state_check_after = Instant::now(); // when to ask the TV again while a TV UI is up
    // The TV hides its cursor while the arrows are used: OK then means the focused item,
    // not a click where the pointer was left.
    let mut pointer_hidden = false;
    // Home was handed to the TV: the remote is let go only once Home is released, or the TV
    // would get the key's repeats and its home would close at once.
    let mut let_go_at: Option<Instant> = None;
    // The TV's quick menu is an overlay no API reports: the menu key hands the remote to
    // the TV and the next menu or back key takes it back, while the box's input is in front.
    let mut menu_mode = false;

    let turns = Arc::new(AtomicU64::new(0));
    watch_main_loop(turns.clone());

    loop {
        turns.fetch_add(1, Ordering::Relaxed);
        // Hold the remote only for the box; the TV gets it back while its own UI is up.
        let fwd = active && tv_ui.is_none() && !menu_mode;
        if fwd {
            pointer.connect();
            // A previous instance may still be exiting with the grab; this retries until it is gone.
            grabbed = grabbed || grab(&slots[remote], true);
        }

        let luna_fd = luna.stdout.as_ref().unwrap().as_raw_fd();
        let mut fds: Vec<RawFd> = slots.iter().map(|slot| slot.as_raw_fd()).collect();
        fds.push(luna_fd);
        fds.extend(pointer.adb.as_ref().map(|adb| adb.as_raw_fd()));
        let mut polled: Vec<libc::pollfd> = fds.iter().map(|&fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
        let timeout = if wheel_left != 0.0 {
            FRAME
        } else if home_at.is_some() || pointer.connecting.is_some() || tv_ui.is_some() {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(1)
        };
        unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as _, timeout.as_millis() as _) };
        let readable = |fd: RawFd| polled.iter().any(|p| p.fd == fd && p.revents != 0);
        let now = Instant::now();

        if readable(luna_fd) {
            let mut chunk = [0; 65536];
            let read = luna.stdout.as_mut().unwrap().read(&mut chunk)?;
            if read == 0 {
                luna.wait()?;
                thread::sleep(Duration::from_secs(1));
                luna = watch_foreground()?;
                luna_buf = b"\n".to_vec(); // an empty line: nothing known to be in the foreground
            }
            luna_buf.extend(&chunk[..read]);
            while let Some(end) = luna_buf.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = luna_buf.drain(..=end).collect();
                let text = String::from_utf8_lossy(&line);
                let now_active = app_ids(&text) == [app];
                if now_active != active {
                    active = now_active;
                    log!("box input {} foreground", if active { "in" } else { "left" });
                    (wheel_left, home_at) = (0.0, None);
                    // The home does not change the foreground app, so a change means any TV UI
                    // that was up is gone (or an app opened over it). The quick menu's
                    // hand-over only counts while the box's input is what is in front: the
                    // TV's settings app winning the foreground wins over it.
                    tv_ui = None;
                    menu_mode = false;
                    if !active {
                        grabbed = grabbed && !grab(&slots[remote], false);
                        pointer.disconnect();
                    }
                }
            }
        }

        // Home was handed over but its release has not come: let go anyway after a moment.
        if let_go_at.is_some_and(|at| now - at > Duration::from_secs(2)) {
            let_go_at = None;
            grabbed = grabbed && !grab(&slots[remote], false);
        }
        // What the TV draws on top changes without notice, so it is asked again while a TV UI
        // is up, to catch the moment it closes.
        if tv_ui.is_some() && now >= state_check_after {
            state_check_after = now + Duration::from_millis(500);
            if let Some(name) = current_state() {
                // "none": nothing on top. Anything else is the TV's UI in charge of the screen.
                let now_tv_ui = (name != "none").then_some(name);
                // While Home is still held the remote is not let go yet (see let_go_at).
                if now_tv_ui != tv_ui {
                    tv_ui = now_tv_ui;
                    log!("TV UI {}", tv_ui.as_deref().map_or("closed", |id| id));
                    (wheel_left, home_at) = (0.0, None);
                    if tv_ui.is_none() {
                        let_go_at = None;
                    }
                }
            }
        }

        let box_readable = pointer.adb.as_ref().is_some_and(|adb| readable(adb.as_raw_fd()));
        pointer.pump(box_readable);

        for (index, mut slot) in slots.iter().enumerate() {
            if !readable(slot.as_raw_fd()) {
                continue;
            }
            let mut data = [0; EVENT_SIZE * 64];
            let Ok(read) = slot.read(&mut data) else { continue };
            if index != remote {
                // The remote in use is on another slot than we thought: hold that one instead.
                if grabbed {
                    grab(&slots[remote], false);
                }
                if index == sink {
                    sink = remote;
                }
                remote = index;
                grabbed = fwd && grab(slot, true);
                log!("remote is on slot {remote}");
            }
            let mut passed = Vec::new();
            let mut moved = false;
            for raw in data[..read].chunks_exact(EVENT_SIZE) {
                let kind = u16::from_ne_bytes(raw[EVENT_SIZE - 8..EVENT_SIZE - 6].try_into().unwrap());
                let code = u16::from_ne_bytes(raw[EVENT_SIZE - 6..EVENT_SIZE - 4].try_into().unwrap());
                let value = i32::from_ne_bytes(raw[EVENT_SIZE - 4..].try_into().unwrap());
                if !matches!((kind, code), (EV_KEY, BTN_LEFT) | (EV_KEY, LG_HOME) | (EV_REL, REL_WHEEL)) {
                    passed.extend(raw);
                }
                match (kind, code) {
                    (EV_ABS, ABS_X) => {
                        if value != pointer.position.0 {
                            moved = true;
                            pointer_hidden = false; // a moving hand brings the cursor back
                        }
                        pointer.position.0 = value;
                    }
                    (EV_ABS, ABS_Y) => {
                        if value != pointer.position.1 {
                            moved = true;
                            pointer_hidden = false;
                        }
                        pointer.position.1 = value;
                    }
                    // Home handed to the TV and now released: the remote goes back to it.
                    (EV_KEY, LG_HOME) if value == 0 && let_go_at.is_some() => {
                        let_go_at = None;
                        grabbed = grabbed && !grab(&slots[remote], false);
                    }
                    // The TV's quick menu is an overlay no API reports: the menu key hands
                    // the remote to the TV and the next menu, back or exit key takes it back.
                    // Only while the box's input is what is in front: once the TV's settings
                    // app has the foreground, the rule above wins and this one is over.
                    (EV_KEY, code)
                        if value == 1
                            && active
                            && (code == LG_MENU || (menu_mode && (LG_BACK.contains(&code) || code == LG_EXIT))) =>
                    {
                        menu_mode = code == LG_MENU && !menu_mode;
                        log!("TV menu {}", if menu_mode { "open: remote handed back to the TV" } else { "closed" });
                        if menu_mode {
                            grabbed = grabbed && !grab(&slots[remote], false);
                        }
                    }
                    // Home from the quick menu opens the TV's home: let that rule take over.
                    (EV_KEY, LG_HOME) if value == 1 && menu_mode => {
                        menu_mode = false;
                        tv_ui = Some("home".into());
                        state_check_after = now + Duration::from_millis(800);
                        log!("TV menu left by Home");
                    }
                    _ if !fwd => {}
                    // Cursor hidden (the arrows were used): OK opens the item that has the
                    // focus, where a mouse click would go to where the pointer was left.
                    (EV_KEY, BTN_LEFT) if pointer_hidden => {
                        if value == 0 {
                            pointer.tap_key(ANDROID_DPAD_CENTER);
                        }
                    }
                    (EV_KEY, BTN_LEFT) => {
                        pointer.point();
                        match value {
                            1 => pointer.press(),
                            0 => {
                                pointer.release();
                                pointer.point();
                            }
                            _ => {}
                        }
                    }
                    (EV_REL, REL_WHEEL) if !pointer.pressed => {
                        if wheel_left == 0.0 {
                            wheel_stepped = now;
                        }
                        wheel_left += value as f64;
                    }
                    // A tap goes to the box; a hold is handed to the TV once it lasts long enough.
                    (EV_KEY, LG_HOME) if value == 1 => home_at = Some(now),
                    (EV_KEY, LG_HOME) if value == 0 && home_at.take().is_some() => pointer.tap_key(ANDROID_HOME),
                    (EV_KEY, code) if value == 1 && (DPAD_KEYS.contains(&code) || code == LG_CURSOR_HIDDEN) => {
                        pointer.leave();
                        pointer_hidden = true;
                    }
                    _ => {}
                }
            }
            if fwd && !passed.is_empty() {
                feed(&slots[sink], &passed)?;
            }
            if fwd && moved {
                pointer.point();
            }
        }

        if home_at.is_some_and(|pressed| now - pressed > HOME_HOLD) {
            home_at = None;
            for value in [1, 0] {
                feed(&slots[sink], &[event(EV_KEY, LG_HOME, value), event(0, 0, 0)].concat())?;
            }
            // The TV's home is opening: do not forward anything to the box until it closes.
            // The remote is let go once Home is released (see let_go_at).
            if tv_ui.is_none() {
                tv_ui = Some("home".into());
                state_check_after = now + Duration::from_millis(800); // let the home open first
                let_go_at = Some(now);
                pointer.disconnect();
                log!("TV UI home");
            }
        }
        if wheel_left != 0.0 {
            let elapsed = (now - wheel_stepped).as_secs_f64();
            let step = if wheel_left.abs() < 0.05 { wheel_left } else { wheel_left * (1.0 - (-elapsed / WHEEL_GLIDE).exp()) };
            wheel_stepped = now;
            wheel_left -= step;
            if step != 0.0 {
                pointer.scroll(step);
            }
            if wheel_left == 0.0 {
                pointer.point(); // whatever scrolled under the pointer is now the hovered item
            }
        }
    }
}
