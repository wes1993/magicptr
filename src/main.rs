//! Forward the LG Magic Remote pointer to an Android box as mouse hover, clicks and scrolling.
//!
//! Runs as root on the TV. While the box's HDMI input is in the foreground it takes over the
//! remote's evdev node and injects pointer input on the box through a helper it installs and
//! runs there over ADB (see helper/). The TV still gets everything but the click, the wheel
//! and Home, passed on through the device of another remote slot, so its cursor keeps working
//! without its own UI reacting.

mod adb;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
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

static HELPER_BINARY: &[u8] = include_bytes!("../helper-native/magicptr-helper");
/// The helper is kept under the version that shipped it, so a box that already has this version
/// is never asked to take it again: the shell command below only uploads when the file is missing
/// or a different size.
const HELPER_VERSIONED: &str = concat!("/data/local/tmp/magicptr-helper-", env!("CARGO_PKG_VERSION"));
/// Ends helpers left behind by connections that died without the box noticing (by exact name, so
/// it cannot match the shell running this), then runs the versioned binary from a name of its
/// own. The run path is never reused, so a copy still mapped by a dying process can never make
/// the move fail with "Text file busy".
const HELPER_COMMAND: &str =
    "exec:pkill -9 -x magicptr-helper-run; run=/data/local/tmp/magicptr-helper-run-$$; cp -f {helper} $run || mv -f {helper} $run; sync; chmod 755 $run; wm size; PATH=/debug_ramdisk:$PATH exec su -c $run";
/// Asks the box whether it already holds the right helper: prints its size and md5, if any.
fn helper_probe_command() -> String {
    format!("set -- $(md5sum {HELPER_VERSIONED} 2>/dev/null); echo ${{1:-missing}}")
}
/// The helper's own md5, computed once, to compare against what the box reports.
fn helper_md5() -> String {
    md5_hex(HELPER_BINARY)
}

/// MD5 of `data`, in the same lower-case hex `md5sum` prints.
fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
        14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
        21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];
    let mut message = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend(bits.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for block in message.chunks(64) {
        let mut m = [0u32; 16];
        for (i, word) in block.chunks(4).enumerate() {
            m[i] = u32::from_le_bytes(word.try_into().unwrap());
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    [a0, b0, c0, d0].iter().flat_map(|word| word.to_le_bytes()).map(|byte| format!("{byte:02x}")).collect()
}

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
/// The "0" key, held to pause magicptr and give the remote back to the TV.
const LG_ZERO: u16 = 11;
/// How long "0" must be held to toggle the pause.
const ZERO_HOLD: Duration = Duration::from_millis(1200);
/// How long a pause lasts before magicptr takes the remote back.
const PAUSE_FOR: Duration = Duration::from_secs(60);
/// Sent by the TV itself when its cursor fades out.
const LG_CURSOR_HIDDEN: u16 = 0x4af;
const ANDROID_HOME: u32 = 3; // KeyEvent.KEYCODE_HOME
const ANDROID_DPAD_CENTER: u32 = 23;
const ANDROID_DPAD_UP: u32 = 19;
const ANDROID_DPAD_DOWN: u32 = 20;
const ANDROID_DPAD_LEFT: u32 = 21;
const ANDROID_DPAD_RIGHT: u32 = 22;

const EVIOCGRAB: u32 = 0x4004_4590;
const EVIOCGABS: u32 = 0x8018_4540;
/// The kernel's input_event as this process sees it: a timeval, then type, code and value.
const EVENT_SIZE: usize = 2 * std::mem::size_of::<usize>() + 8;

/// The foreground watcher's process, for the watchdog to end before it restarts us.
static WATCHER: AtomicI32 = AtomicI32::new(0);

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        println!("{} {}", $crate::clock(), format!($($arg)*));
        let _ = std::io::stdout().flush();
    }};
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

/// The Android keycode a TV DPAD key on the remote should activate on the box.
fn android_dpad(code: u16) -> Option<u32> {
    Some(match code {
        28 => ANDROID_DPAD_CENTER, // Enter
        103 => ANDROID_DPAD_UP,
        105 => ANDROID_DPAD_LEFT,
        106 => ANDROID_DPAD_RIGHT,
        108 => ANDROID_DPAD_DOWN,
        _ => return None,
    })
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
    /// Whether the helper currently has the button held down.
    down_sent: bool,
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
                    let want = helper_md5();
                    let found = adb.run(&helper_probe_command())?;
                    let found = found.trim();
                    if found == want {
                        log!("helper {} already on the box", HELPER_VERSIONED);
                    } else {
                        log!("helper {} missing or stale on the box (found {found}), sending {} bytes", HELPER_VERSIONED, HELPER_BINARY.len());
                        adb.push(HELPER_VERSIONED, HELPER_BINARY)?;
                        let after = adb.run(&helper_probe_command())?;
                        log!("box now reports md5 {}", after.trim());
                    }
                    let command = HELPER_COMMAND.replace("{helper}", HELPER_VERSIONED);
                    log!("starting the helper");
                    adb.open(&command)?;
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
            self.down_sent = false;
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
        if self.pressed {
            if !self.down_sent {
                self.down_sent = self.send(format!("down {x} {y}"), false);
            }
            self.send(format!("move {x} {y}"), true);
        } else {
            self.send(format!("hover {x} {y}"), true);
        }
    }

    fn press(&mut self) {
        if !self.pressed {
            self.pressed = true;
            let (x, y) = self.target();
            self.down_sent = self.send(format!("down {x} {y}"), false);
        }
    }

    fn release(&mut self) {
        if self.pressed {
            if self.down_sent {
                let (x, y) = self.target();
                self.send(format!("up {x} {y}"), false);
                self.down_sent = false;
            }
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

fn main() -> io::Result<()> {
    // Only one magicptr may hold the remote at a time: take an exclusive lock so a second start
    // refuses to run instead of fighting the first over the evdev grab (which left the remote
    // dead). The lock disappears automatically when we exit.
    let mut lock = OpenOptions::new().create(true).read(true).write(true).open("/tmp/magicptr.lock")?;
    unsafe {
        if libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) != 0 {
            eprintln!("another magicptr instance is already running; refusing to start");
            std::process::exit(3);
        }
    }
    lock.set_len(0)?;
    writeln!(lock, "{}", std::process::id())?;

    let pidfile = PathBuf::from("/tmp/magicptr.pid");
    std::fs::write(&pidfile, std::process::id().to_string())?;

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
        down_sent: false,
        position: (0, 0),
        remote_size: (axis_maximum(&slots[0], ABS_X), axis_maximum(&slots[0], ABS_Y)),
        box_size: (1920, 1080),
    };

    let mut luna = watch_foreground()?;
    let mut luna_buf = Vec::new();
    let mut active = false;
    let mut in_front = false; // whether the box's input is the TV's foreground app (ignores the pause)
    let mut wheel_left = 0.0; // notches the wheel turned that are still to be scrolled
    let mut wheel_stepped = Instant::now();
    let mut home_at: Option<Instant> = None; // when Home went down, while undecided between box and TV
    let mut zero_at: Option<Instant> = None; // when "0" went down, while undecided whether it is a pause
    let mut paused = false; // set by holding "0": the remote is back with the TV
    let mut pause_until: Option<Instant> = None;
    let mut pointer_hovering = false; // true while the LG cursor is visible/moving
    let mut ok_uses_pointer = false; // whether the current OK press should click the pointer

    let turns = Arc::new(AtomicU64::new(0));
    watch_main_loop(turns.clone());

    loop {
        turns.fetch_add(1, Ordering::Relaxed);
        if active {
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
        } else if home_at.is_some() || zero_at.is_some() || pause_until.is_some() || pointer.connecting.is_some() {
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
                // While paused the remote belongs to the TV, whatever is in the foreground.
                in_front = app_ids(&String::from_utf8_lossy(&line)) == [app];
                let want = in_front && !paused;
                if want != active {
                    active = want;
                    log!("box input {} foreground", if active { "in" } else { "left" });
                    (wheel_left, home_at) = (0.0, None);
                    if !active {
                        pointer_hovering = false;
                        ok_uses_pointer = false;
                    }
                    if !active {
                        // While paused, keep holding the remote so the resume tap reaches us.
                        grabbed = if paused { true } else { grabbed && !grab(&slots[remote], false) };
                        pointer.disconnect();
                    } else {
                        grabbed = grabbed || grab(&slots[remote], true);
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
                grabbed = active && grab(slot, true);
                log!("remote is on slot {remote}");
            }
            let mut passed = Vec::new();
            let mut moved = false;
            for raw in data[..read].chunks_exact(EVENT_SIZE) {
                let kind = u16::from_ne_bytes(raw[EVENT_SIZE - 8..EVENT_SIZE - 6].try_into().unwrap());
                let code = u16::from_ne_bytes(raw[EVENT_SIZE - 6..EVENT_SIZE - 4].try_into().unwrap());
                let value = i32::from_ne_bytes(raw[EVENT_SIZE - 4..].try_into().unwrap());
                let is_dpad = kind == EV_KEY && DPAD_KEYS.contains(&code);
                // "0" toggles the pause, so it never reaches the TV while we hold the remote;
                // when paused it still has to reach us, hence the grab stays on.
                let is_zero = kind == EV_KEY && code == LG_ZERO;
                if !matches!((kind, code), (EV_KEY, BTN_LEFT) | (EV_KEY, LG_HOME) | (EV_REL, REL_WHEEL))
                    // While the box is in front, the arrows are sent to the box directly; feeding
                    // them to the TV too would have the TV forward them over CEC once more, moving
                    // the box's focus twice.
                    && !(active && is_dpad)
                    && !(active && is_zero)
                {
                    passed.extend(raw);
                }
                match (kind, code) {
                    (EV_ABS, ABS_X) => {
                        (pointer.position.0, moved) = (value, true);
                        pointer_hovering = true;
                    }
                    (EV_ABS, ABS_Y) => {
                        (pointer.position.1, moved) = (value, true);
                        pointer_hovering = true;
                    }
                    _ if !active && !is_zero => {}
                    (EV_KEY, BTN_LEFT) => match value {
                        1 => {
                            ok_uses_pointer = pointer_hovering;
                            if ok_uses_pointer {
                                pointer.point();
                                pointer.press();
                            }
                        }
                        0 => {
                            if ok_uses_pointer {
                                pointer.release();
                                pointer.point();
                            } else {
                                pointer.tap_key(ANDROID_DPAD_CENTER);
                            }
                            ok_uses_pointer = false;
                        }
                        _ => {}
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
                    // Holding "0" hands the remote back to the TV for a few seconds; magicptr
                    // takes it again by itself once they are over.
                    (EV_KEY, LG_ZERO) if value == 1 => zero_at = Some(now),
                    (EV_KEY, LG_ZERO) if value == 0 => {
                        if zero_at.take().is_some_and(|pressed| now - pressed > ZERO_HOLD) {
                            paused = true;
                            pause_until = Some(now + PAUSE_FOR);
                            // Let go of the remote: plain TV control, no cursor on the box.
                            grabbed = grabbed && !grab(&slots[remote], false);
                            pointer.disconnect();
                            pointer_hovering = false;
                            ok_uses_pointer = false;
                            active = false;
                            log!("paused for {}s: remote handed back to the TV", PAUSE_FOR.as_secs());
                        }
                    }
                    (EV_KEY, code) if value == 1 && (DPAD_KEYS.contains(&code) || code == LG_CURSOR_HIDDEN) => {
                        pointer.leave();
                        pointer_hovering = false;
                        // Move the box's focus with the remote's arrows, as a real remote would.
                        if let Some(android) = android_dpad(code) {
                            pointer.tap_key(android);
                        }
                    }
                    _ => {}
                }
            }
            if active && !passed.is_empty() {
                feed(&slots[sink], &passed)?;
            }
            if active && moved {
                pointer.point();
            }
        }

        if home_at.is_some_and(|pressed| now - pressed > HOME_HOLD) {
            home_at = None;
            for value in [1, 0] {
                feed(&slots[sink], &[event(EV_KEY, LG_HOME, value), event(0, 0, 0)].concat())?;
            }
        }
        // The pause is over: take the remote back if the box's input is still in front.
        if pause_until.is_some_and(|until| now >= until) {
            pause_until = None;
            paused = false;
            log!("pause over");
        }
        if in_front && !paused && !active {
            active = true;
            log!("box input in foreground");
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
