# AGENT.md - contesto operativo completo

Note per un agente che riprende questo lavoro. Tutto verificato sul campo.

## Dispositivi e rete

| Cosa | Dettagli |
|---|---|
| TV LG | `55EG9A7V-ZB`, webOS **2.2.0**, `192.168.0.200`, utente `root`, SSH chiave `~/.ssh/lg_webos` |
| Raspberry Pi | Pi 4 Model B Rev 1.5, `192.168.0.219`, **LineageOS 24 ATV** = Android **17** (SDK 37), aarch64, Wi-Fi (`wlan0`) |
| Box ADB | porta **5555** (TCP), chiave ADB: quella generata da magicptr sulla TV (`/home/root/magicptr/adbkey`) |
| Raspberry SSH | porta **22**, root, chiave dedicata (NON committare mai la privata) |

Nota: adb/dropbear del Pi supporta solo streaming file, non sftp/scp: per trasferire si usa
`ssh 'cat > file' < file` (o `adb push` dove disponibile).

## Root e Magisk

- Magisk **31.1**, `su` in `/debug_ramdisk/su`, `ro.secure=1`, build `userdebug`.
- Nel contesto ADB shell (uid 2000) `su` esiste solo con il PATH giusto:

```sh
export PATH=/debug_ramdisk:$PATH
su -c '...'
```

- Contesto ottenuto: `u:r:magisk:s0`, `uid=0`. SELinux del device: **permissivo**
  (`avc: denied ... permissive=1` nei log è normale, non blocca).
- `/dev/uinput` è `crw-rw---- uhid:uhid`: solo root.

## Filesystem di sistema: / è ext4 montato RO

Il root è la partizione di sistema: `/dev/block/mmcblk0p5 on / type ext4 (ro,seclabel,...)`.
Per modificare `/system/etc/init/lg-interface.rc`:

```sh
su -c 'mount -o rw,remount / && echo RW_OK'
# ... copia/modifica del file ...
su -c 'chown root:root /system/etc/init/lg-interface.rc; chmod 644 /system/etc/init/lg-interface.rc'
su -c 'restorecon /system/etc/init/lg-interface.rc'
su -c 'sync; mount -o remount,ro / && echo RO_OK'
```

Attenzioni:
- il remount RO può fallire con "Device or resource busy" se non si fa `sync` prima;
- `systemctl` non esiste; il servizio luna si chiama `LunaSysService` (`initctl list`);
- `/home` non esiste e non è creabile (fs RO): i file nostri stanno in `/data/lg-interface`.

## Script e servizi installati

Tutti in `/data/lg-interface/` (root:root, 755):

| File | Ruolo |
|---|---|
| `cec-wake-loop.sh` | worker: poll HPD (`/sys/class/drm/card0-HDMI-A-1/status`) ogni 1 s; TV accesa -> `stay_on_while_plugged_in=7` + wake se schermo spento; TV spenta -> `0` |
| `cec-wake-watchdog.sh` | supervisore del worker (loop infinito) |
| `cec-wake-start.sh` | wrapper: `exec watchdog >log 2>&1` |
| `plezy-poster-fix.sh` | ogni 30 s: poster Plezy -> MediaStore -> `content://media/...` nel DB Watch Next |
| `overscan.sh` | `wm size 1904x1080`; interruttore `RUN_OVERSCAN` (0 = nessuna azione) |

Servizi init in `/system/etc/init/lg-interface.rc` (`seclabel u:r:magisk:s0`,
`class late_start`):

- `lg-interface` -> `cec-wake-start.sh` (permanente, init lo riavvia)
- `lg-interface-once` -> `overscan.sh` (`oneshot`)
- `lg-interface-posters` -> `plezy-poster-fix.sh` (permanente)

Verifica:

```sh
getprop init.svc.lg-interface          # running
getprop init.svc.lg-interface-once     # stopped (dopo l'esecuzione)
getprop init.svc.lg-interface-posters  # running
ps -A -o PID,PPID,ARGS | grep cec-wake  # PPID 1 = supervisionato da init
```

Riavvio servizio: `su -c 'setprop ctl.restart lg-interface'`.

Log (sovrascritti a ogni avvio):

- `/data/lg-interface/cec-wake.log`
- `/data/adb/overscan.log`
- `/data/lg-interface/plezy-poster-fix.log`

## CEC (TV LG)

- Tool: `/vendor/bin/cec-ctl`, device `/dev/cec0` (solo root).
- Topologia: TV LG (vendor `0x00e091`) su HDMI 3 (physical 3.0.0.0), Raspberry = Playback (LA 4).
- **Wake funziona**: `cec-ctl -d /dev/cec0 --to 0 --image-view-on` accende la TV.
- **Standby NON funziona** (limite firmware webOS 2.2): `--standby` viene trasmesso ma la TV resta accesa.
- Lettura stato TV: `--to 0 --give-device-power-status` (`pwr-state: on|standby`).
- Quando magicptr è attivo il telecomando è agganciato e i tasti NON passano via CEC.

## Overscan / wm size

- `wm size` override attuale: **1904x1080** (persiste al riavvio).
- Il launcher stock Google TV segnala "risoluzione non supportata" per 1904x1080
  (supporta solo 8K/4K/1080p/720p). Il trucco: reset a 1920, riavvio launcher, poi set 1904.
- Con `RUN_OVERSCAN=0` lo script non tocca nulla.
- Home di default: `com.google.android.apps.tv.launcherx` (Google TV); AT4K (`com.overdevs.at4k`)
  è installato come candidato priorità 0.

## Poster "Continua a guardare"

- Plezy (`com.edde746.plezy`) pubblica `watch_next_programs` con poster
  `content://com.edde746.plezy.systemshelf.artwork/...`: provider **non esportato**,
  le altre app ricevono `SecurityException`.
- Root può leggerlo: `content read --uri <uri>`.
- Workaround: estrai il JPEG, salva in `/sdcard/plezy_posters`, indicizza con
  `content call --uri content://media --method scan_file --arg <path>`, riscrivi
  `poster_art_uri` con `content://media/external/images/media/<id>`.
- Il DB Watch Next: `/data/data/com.android.providers.tv/databases/tv.db` (backup in `/data/local/tmp/tvdb-backup/`).
- La Home Google non mostra le voci di Plezy (filtra per app), AT4K le mostra.
- AT4K ha `READ_MEDIA_IMAGES` concesso a mano (`pm grant`); declara anche `READ_TV_LISTINGS`.

## magicptr (TV LG <-> box)

- App TV: `io.github.ttmx.magicptr` (fork `wes1993/magicptr`, branch main in uso da altre sessioni).
- Avvio sulla TV: `/var/lib/webosbrew/init.d/magicptr` (argomenti: box, app HDMI, chiave ADB).
- Log TV: `/tmp/magicptr.log`; processo: `/tmp/magicptr.pid`.
- La porta 5555 del Pi è aperta; adbd TCP abilitato.

## Home Assistant

- `shell_command.wake_tv_cec` in `/config/shell_commands.yaml`:
  `ssh -o StrictHostKeyChecking=no -i /config/.ssh/raspberry_pi root@192.168.0.219 'cec-ctl -d /dev/cec0 --to 0 --image-view-on'`
- La chiave privata sta in `/config/.ssh/raspberry_pi` (600), NON qui.
- Automazione: trigger device `media_player` -> `turn_on` -> azione `shell_command.wake_tv_cec`.
  Serve anche a far tornare l'entità webOS a `off` invece di `unavailable`.

## Altre cose note

- Non disattivare `com.google.android.tungsten.setupwraith`: possiede la rete Wi-Fi salvata;
  disattivarlo fa cadere Wi-Fi e ADB (il Pi è solo su Wi-Fi).
- UID utili: Plezy 10113, Plume 10115, AT4K 10124.
- `dumpsys power` si blocca su questo device: usare `/proc/meminfo`, `logcat -b events -s screen_toggled`
  (`screen_toggled: 1|0`) per lo stato schermo, `/sys/class/drm/.../status` per HPD.
