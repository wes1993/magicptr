# raspberry-lg-interface

Script e configurazioni per la Raspberry Pi 4 (LineageOS 24 ATV, Android 17)
collegata alla TV LG 55EG9A7V, e per l'integrazione con Home Assistant.

## Cosa contiene

| File | Dove va | Cosa fa |
|---|---|---|
| `scripts/cec-wake-loop.sh` | `/data/lg-interface/` | Worker: segue l'hotplug HDMI (HPD). TV accesa -> `stay_on_while_plugged_in=7` (schermo sempre attivo) e wake se era spento; TV spenta -> `stay_on=0` (timeout normale). |
| `scripts/cec-wake-watchdog.sh` | `/data/lg-interface/` | Supervisore: riavvia il worker se muore. |
| `scripts/cec-wake-start.sh` | `/data/lg-interface/` | Wrapper di avvio con log. |
| `scripts/overscan.sh` | `/data/lg-interface/` | Compensa l'overscan con `wm size 1904x1080`, riavviando il launcher stock e verificando che l'avviso sparisca. Interruttore `RUN_OVERSCAN` in cima (0 = non fa nulla). |
| `scripts/plezy-poster-fix.sh` | `/data/lg-interface/` | Rende leggibili i poster di Plezy: estrae l'artwork (root), lo indicizza in MediaStore e riscrive `poster_art_uri` come `content://media/...`. |
| `system/lg-interface.rc` | `/system/etc/init/` | Servizi init: `lg-interface` (watchdog), `lg-interface-once` (overscan, oneshot), `lg-interface-posters`. |
| `homeassistant/shell_commands.yaml` | HA `/config/shell_commands.yaml` | `wake_tv_cec`: wake della TV via CEC (`cec-ctl --image-view-on`). |
| `homeassistant/automation_tv_cec_turn_on.yaml` | HA automations | Al `media_player.turn_on` della TV webOS esegue il wake CEC. |

## Log

- `/data/lg-interface/cec-wake.log`
- `/data/adb/overscan.log`
- `/data/lg-interface/plezy-poster-fix.log`

## Deploy sulla Raspberry

```sh
# script (nessun remount)
adb push scripts/*.sh /data/local/tmp/
adb shell su -c 'cp /data/local/tmp/*.sh /data/lg-interface/ && chmod 755 /data/lg-interface/*.sh'

# servizi init (richiede remount di / in scrittura)
adb push system/lg-interface.rc /data/local/tmp/
adb shell su -c 'mount -o rw,remount / && cp /data/local/tmp/lg-interface.rc /system/etc/init/ && chmod 644 /system/etc/init/lg-interface.rc && restorecon /system/etc/init/lg-interface.rc && sync && mount -o remount,ro /'
```

I servizi partono al boot; per applicare subito: `su -c 'setprop ctl.restart lg-interface'`.

## Ripristino

- `stop lg-interface`, `stop lg-interface-once`, `stop lg-interface-posters`
- rimuovere `/system/etc/init/lg-interface.rc` (stessa procedura di remount)
- `settings put global stay_on_while_plugged_in 0`
- `wm size reset`
- `pm enable com.google.android.apps.tv.dreamx` (screensaver) ecc.

## Note

- La chiave SSH privata usata per la Raspberry NON va committata.
- Il fix dei poster dipende dal provider privato di Plezy: se Plezy cambia formato, lo script va adattato.
