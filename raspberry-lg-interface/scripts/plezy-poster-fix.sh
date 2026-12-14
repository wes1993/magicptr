#!/system/bin/sh
# plezy-poster-fix.sh
#
# Plezy pubblica le voci "Continua a guardare" con poster content:// che solo
# lui puo' leggere, e le riscrive a ogni aggiornamento. Questo loop (root)
# estrae i poster, li salva in /sdcard/plezy_posters, li indicizza in
# MediaStore e riscrive il database Watch Next con URI content://media
# leggibili dal launcher (AT4K ha READ_MEDIA_IMAGES).
#
# Gira come servizio init (lg-interface-posters).

export PATH=/system/bin:/vendor/bin:$PATH

DB=/data/data/com.android.providers.tv/databases/tv.db
DIR=/sdcard/plezy_posters
PDIR=/storage/emulated/0/plezy_posters
PKG=com.edde746.plezy

mkdir -p "$DIR"

while :; do
    sqlite3 "$DB" "select distinct poster_art_uri from watch_next_programs where poster_art_uri like 'content://$PKG%' or poster_art_uri like 'file://$DIR/%';" 2>/dev/null | while read -r uri; do
        [ -z "$uri" ] && continue
        case "$uri" in
            file://*)
                f="${uri#file://}"
                ;;
            *)
                name=$(echo "$uri" | md5sum | cut -d' ' -f1)
                f="$DIR/$name.jpg"
                if [ ! -s "$f" ]; then
                    content read --uri "$uri" > "$f" 2>/dev/null
                fi
                ;;
        esac
        if [ ! -s "$f" ]; then
            rm -f "$f"
            echo "$(date) impossibile estrarre: $uri"
            continue
        fi
        case "$f" in
            /sdcard/*) pf="/storage/emulated/0/${f#/sdcard/}" ;;
            *) pf="$f" ;;
        esac
        base=$(basename "$f")
        id=$(content query --uri content://media/external/images/media --projection _id:_data 2>/dev/null | grep "$base" | sed -n 's/.*_id=\([0-9]*\).*/\1/p' | head -1)
        if [ -z "$id" ]; then
            content call --uri content://media --method scan_file --arg "$pf" >/dev/null 2>&1
            sleep 1
            id=$(content query --uri content://media/external/images/media --projection _id:_data 2>/dev/null | grep "$base" | sed -n 's/.*_id=\([0-9]*\).*/\1/p' | head -1)
        fi
        if [ -n "$id" ]; then
            sqlite3 "$DB" "pragma busy_timeout=5000; update watch_next_programs set poster_art_uri='content://media/external/images/media/$id' where poster_art_uri='$uri';" 2>/dev/null
            echo "$(date) corretto: $uri -> media/$id"
        else
            echo "$(date) non indicizzato: $pf"
        fi
    done
    sleep 30
done
