#!/bin/sh
# Installiert oder aktualisiert den Server. Als root aufrufen, im Ordner mit `server` und
# `claudecord.service`:  sh install.sh
set -eu

cd "$(dirname "$0")"

id claudecord >/dev/null 2>&1 ||
    useradd --system --no-create-home --shell /usr/sbin/nologin claudecord

install -d /usr/local/lib/claudecord
install -m 755 server /usr/local/lib/claudecord/server
install -m 644 claudecord.service /etc/systemd/system/claudecord.service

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

systemctl daemon-reload
systemctl enable claudecord
systemctl restart claudecord
sleep 1
systemctl --no-pager --lines 5 status claudecord
echo
echo "Fertig. Konten verwalten: claudecord liste | freischalten | sperren | entfernen <Name>"
