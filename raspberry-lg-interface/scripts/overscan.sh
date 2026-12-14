#!/system/bin/sh

export PATH=/system/bin:/system/xbin:/vendor/bin:$PATH

LOG=/data/adb/overscan.log
PKG=com.google.android.apps.tv.launcherx

# Interruttore: 1 = script completo attivo, 0 = solo garanzia 1904x1080 ed esce.
RUN_OVERSCAN=0

# Quante volte il launcher ha già segnalato la risoluzione non supportata.
warn_count() {
    logcat -d -s HomeActivityPeerImpl:E 2>/dev/null | grep -c "non supporta"
}

exec > "$LOG" 2>&1

echo "===== START $(date) ====="

# Interruttore di sospensione: con 0 non si fa NULLA (nemmeno la risoluzione).
if [ "$RUN_OVERSCAN" != "1" ]; then
    echo "overscan sospeso dall'interruttore (RUN_OVERSCAN=$RUN_OVERSCAN): esco"
    exit 0
fi

# La risoluzione deve essere sempre 1904x1080, con qualunque launcher.
CUR=$(wm size | sed -n 's/.*Override size: *//p')
if [ "$CUR" = "1904x1080" ]; then
    echo "risoluzione già 1904x1080"
else
    echo "imposto 1904x1080 (era: ${CUR:-nessun override})"
    wm size 1904x1080
fi

# Se il launcher stock è disabilitato:
# - senza processo attivo: la risoluzione è già garantita sopra, esce
# - con un processo attivo: non facciamo nulla (non è avviabile senza riabilitarlo)
if pm list packages -d 2>/dev/null | grep -qx "package:$PKG"; then
    if [ -n "$(pidof "$PKG")" ]; then
        echo "$PKG disabilitato ma in esecuzione: non faccio nulla"
    else
        echo "$PKG disabilitato senza processo: nulla da fare"
    fi
    wm size
    exit 0
fi

# Questo script ha senso solo con la Home stock: con un altro launcher non deve girare.
HOME_PKG=$(cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.HOME 2>/dev/null | tail -1 | cut -d/ -f1)
if [ "$HOME_PKG" != "$PKG" ]; then
    echo "Home di default: $HOME_PKG (non $PKG): esco senza fare nulla"
    exit 0
fi
echo "Home di default: $HOME_PKG"

# Attende che il launcher abbia un PID (il boot non serve attenderlo)
i=0
while [ -z "$(pidof "$PKG")" ]; do
    sleep 1
    i=$((i+1))
    if [ "$i" -ge 180 ]; then
        echo "TIMEOUT attesa PID iniziale"
        exit 1
    fi
done

ok=0
touched=0
# Se lo script esce in errore dopo aver toccato wm size, rimetti sempre 1904:
# non deve mai restare la risoluzione piena 1920.
trap '[ "$touched" = "1" ] && [ "$ok" != "1" ] && { echo "RIPRISTINO 1904x1080"; wm size 1904x1080; }' EXIT
n=0
while [ "$n" -lt 3 ] && [ "$ok" = "0" ]; do
    n=$((n+1))
    echo "--- tentativo $n ---"
    OLD_PID=$(pidof "$PKG")
    echo "PID iniziale: $OLD_PID"
    BEFORE=$(warn_count)
    echo "avvisi risoluzione finora: $BEFORE"

    # Il launcher deve credere di essere a 1920x1080...
    touched=1
    wm size reset
    echo "wm reset: $?"

    # ...poi lo riavviamo
    am force-stop "$PKG"
    echo "force-stop: $?"

    # Attende la scomparsa del vecchio PID
    i=0
    while [ -n "$OLD_PID" ] && [ "$(pidof "$PKG")" = "$OLD_PID" ]; do
        sleep 1
        i=$((i+1))
        if [ "$i" -ge 60 ]; then
            echo "TIMEOUT vecchio PID"
            exit 1
        fi
    done

    # Attende il nuovo PID
    i=0
    NEW_PID=""
    while [ "$i" -lt 60 ]; do
        NEW_PID=$(pidof "$PKG")
        if [ -n "$NEW_PID" ] && [ "$NEW_PID" != "$OLD_PID" ]; then
            break
        fi
        sleep 1
        i=$((i+1))
    done

    echo "Nuovo PID: $NEW_PID"
    if [ -z "$NEW_PID" ]; then
        echo "ERRORE launcher non avviato"
        exit 1
    fi

    # Lascia assestare il launcher, poi cambia il wm "da sotto"
    sleep 3
    wm size 1904x1080
    echo "wm applicato: $?"
    sleep 2

    # Verifica: dopo il cambio a 1904 il launcher ha segnalato di nuovo
    # la risoluzione non supportata?
    AFTER=$(warn_count)
    echo "avvisi risoluzione dopo: $AFTER"
    if [ "$AFTER" -gt "$BEFORE" ]; then
        echo "avviso risoluzione presente, riprovo"
    else
        echo "nessun avviso: OK"
        ok=1
    fi
done

wm size
echo "===== END $(date) ====="
[ "$ok" = "1" ] || exit 1
