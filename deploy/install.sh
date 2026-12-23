#!/bin/sh
# Installiert oder aktualisiert den Server. Als root aufrufen, im Ordner mit `server` und
# `claudecord.service`:  sh install.sh
#
# Vor jedem Update werden Datenbank, Konten, Programm und Dienst gesichert. Antwortet die neue
# Version nicht, läuft danach wieder die alte. Die Datenbank muss dabei mit zurück, weil ein älterer
# Server eine neuere nicht öffnet. Hochgeladene Dateien sind nicht in der Sicherung.
set -eu

cd "$(dirname "$0")"
lib=/usr/local/lib/claudecord
unit=/etc/systemd/system/claudecord.service
data=/var/lib/claudecord
saves=/var/backups/claudecord
save=$saves/$(date +%Y%m%d-%H%M%S)

command -v curl >/dev/null || { echo "Bitte zuerst curl installieren" >&2; exit 1; }
chmod 755 server
./server hilfe >/dev/null # Läuft das Programm hier überhaupt? Noch ist nichts verändert.

# Die Statusseite antwortet erst, wenn die Datenbank offen ist und der Port für die App steht.
healthy() {
    n=0
    while [ $n -lt 15 ]; do
        sleep 1
        curl -ksf -m 3 -o /dev/null https://127.0.0.1:8080/ && return 0
        n=$((n + 1))
    done
    return 1
}

id claudecord >/dev/null 2>&1 ||
    useradd --system --no-create-home --shell /usr/sbin/nologin claudecord

install -d "$lib"

# Kurzbefehl zum Verwalten. Läuft als claudecord, damit die Dateien dem Dienst gehören.
cat > /usr/local/bin/claudecord <<EOF
#!/bin/sh
exec runuser -u claudecord -- /usr/local/lib/claudecord/server "\$@" \\
    --daten /var/lib/claudecord
EOF
chmod 755 /usr/local/bin/claudecord

if command -v ufw >/dev/null && ufw status | grep -q "^Status: active"; then
    ufw allow 47800/udp
    ufw allow 8080/tcp
fi

if [ -x "$lib/server" ]; then
    install -d -m 700 "$saves" "$save"
    cp -p "$lib/server" "$unit" "$save/"
    systemctl stop claudecord
    if ! tar -C "$data" --exclude=./dateien -cf "$save/daten.tar" .; then
        systemctl start claudecord
        rm -rf "$save"
        echo "Sicherung gescheitert, die alte Version läuft weiter" >&2
        exit 1
    fi
fi

install -m 755 server "$lib/server"
install -m 644 claudecord.service "$unit"
systemctl daemon-reload
systemctl enable claudecord
systemctl start claudecord || true

if healthy; then
    # Die letzten fünf Sicherungen genügen.
    if [ -d "$saves" ]; then
        find "$saves" -mindepth 1 -maxdepth 1 -type d -name '20*' | sort -r | tail -n +6 |
            while read -r old; do rm -rf "$old"; done
    fi
    echo "Der Server läuft."
    [ ! -d "$save" ] || echo "Sicherung der vorigen Version: $save"
    echo "Konten verwalten: claudecord liste | freischalten | sperren | entfernen | passwort <Name>"
    exit 0
fi

echo "Die neue Version antwortet nicht:" >&2
systemctl --no-pager --lines 15 status claudecord >&2 || true
[ -f "$save/daten.tar" ] || exit 1
echo "Zurück zur alten Version ..." >&2
systemctl stop claudecord || true
rm -f "$data/chat.db" "$data/chat.db-wal" "$data/chat.db-shm"
tar -C "$data" -xpf "$save/daten.tar"
install -m 755 "$save/server" "$lib/server"
install -m 644 "$save/claudecord.service" "$unit"
systemctl daemon-reload
systemctl reset-failed claudecord || true
systemctl start claudecord || true
if healthy; then
    echo "Die alte Version läuft wieder. Es ging nichts verloren." >&2
else
    echo "Auch die alte Version antwortet nicht. Die Sicherung liegt in $save" >&2
fi
exit 1
