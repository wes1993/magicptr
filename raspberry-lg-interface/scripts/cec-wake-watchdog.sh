#!/system/bin/sh
# cec-wake-watchdog.sh
#
# Supervisore: tiene vivo il watcher HPD (cec-wake-loop.sh), riavviandolo
# se muore. Non termina mai da solo.

export PATH=/system/bin:/vendor/bin:$PATH

while :; do
    /data/lg-interface/cec-wake-loop.sh
    echo "$(date) watcher terminato (rc=$?), riavvio tra 5s"
    sleep 5
done
