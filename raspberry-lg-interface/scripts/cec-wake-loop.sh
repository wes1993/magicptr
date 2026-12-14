#!/system/bin/sh
# cec-wake-loop.sh
#
# Quando la TV si spegne, la Raspberry resta attiva ma lo schermo va in
# standby dopo il timeout. Quando la TV torna accesa, HDMI-HPD torna
# "connected": questo watcher sveglia il display e, finché la TV è accesa,
# impedisce che lo schermo si spenga per inattività. Quando la TV si spegne,
# ripristina il timeout normale.
#
# Poll HPD (hotplug) del connettore HDMI: nessuna interferenza con lo
# stack CEC di Android (che usa lo stesso /dev/cec0).

export PATH=/system/bin:/vendor/bin:$PATH

HPD=/sys/class/drm/card0-HDMI-A-1/status
INPUT=/system/bin/input

# Ultimo stato schermo noto dagli eventi di sistema: 1 acceso, 0 spento.
last_screen() {
    logcat -b events -d -s screen_toggled 2>/dev/null \
        | tail -1 | grep -o 'screen_toggled: [0-9]*' | tail -1 | awk '{print $2}'
}

wake_if_needed() {
    if [ "$(last_screen)" = "0" ]; then
        echo "$(date) schermo spento: sveglio il display"
        "$INPUT" keyevent 224
    fi
}

# 7 = AC|USB|wireless: lo schermo resta acceso finché è alimentata.
set_stay_on() {
    settings put global stay_on_while_plugged_in "$1"
}

was=$(cat "$HPD" 2>/dev/null)
if [ "$was" = "connected" ]; then
    set_stay_on 7
    wake_if_needed
else
    set_stay_on 0
fi

while :; do
    st=$(cat "$HPD" 2>/dev/null)
    if [ "$st" != "$was" ]; then
        case "$st" in
            connected)
                echo "$(date) TV accesa (HPD connected): sveglio e tengo attivo il display"
                set_stay_on 7
                wake_if_needed
                ;;
            disconnected)
                echo "$(date) TV spenta (HPD disconnected): ripristino il timeout schermo"
                set_stay_on 0
                ;;
        esac
        was=$st
    fi
    sleep 1
done
