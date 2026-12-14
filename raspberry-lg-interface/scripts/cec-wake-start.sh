#!/system/bin/sh
# Avvio del watchdog CEC/HPD con log, usato dal servizio init lg-interface.
exec /data/lg-interface/cec-wake-watchdog.sh >/data/lg-interface/cec-wake.log 2>&1
