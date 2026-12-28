#!/usr/bin/env bash
# Fresh install only. Build as an ordinary user before running this script.
set -euo pipefail
umask 077
die() { echo "$1" >&2; exit 1; }
[[ $EUID == 0 && $# == 3 ]] || die "sudo bash install.sh PUBLIC_IPV4 MEMBERS_FILE PUBLISH_DIR"
here=$(cd "$(dirname "$0")" && pwd)
cfg=/etc/adou-hub
app=/opt/adou-hub
unit=/etc/systemd/system/adou-hub.service
for file in "$cfg" "$app" "$unit" /etc/desklab /opt/desklab; do
    [[ ! -e $file && ! -L $file ]] || die "Existing installation detected. Stop and review."
done
for name in adou-hub desklab-relay; do
    if systemctl cat "$name.service" >/dev/null 2>&1; then die "Existing service: $name"; fi
done
if getent passwd adou-hub >/dev/null || getent group adou-hub >/dev/null; then
    die "Existing service account or group"
fi
[[ -d /run/systemd/system && -x /usr/bin/dotnet ]] || die "Require systemd and /usr/bin/dotnet"
/usr/bin/dotnet --list-runtimes | grep '^Microsoft.NETCore.App 10\.' >/dev/null || die "Need .NET 10"
for part in dll deps.json runtimeconfig.json; do
    [[ -s $3/DeskHub.$part ]] || die "Incomplete publish output"
done
python3 -I "$here/check.py" "$1" "$2"
listeners=$(ss -H -lntu 'sport = :46371 or sport = :18071')
[[ -z $listeners ]] || die "Port 46371 or 18071 in use"
command -v openssl >/dev/null
useradd --system --user-group --no-create-home --home-dir "$app" --shell /usr/sbin/nologin adou-hub
install -d -m 0750 -o root -g adou-hub "$app" "$cfg"
install -m 0640 -o root -g adou-hub "$3"/DeskHub.{dll,deps.json,runtimeconfig.json} "$here/start.sh" "$app/"
install -m 0640 -o root -g adou-hub "$2" "$cfg/members.txt"
python3 -I "$here/check.py" "$1" "$cfg/members.txt"
cd "$cfg"
openssl rand -hex 32 >pfx-password
openssl req -newkey rsa:3072 -x509 -sha256 -days 365 -subj /CN=DeskLabHub \
    -addext 'subjectAltName=DNS:DeskLabHub,IP:'"$1" -addext 'extendedKeyUsage=serverAuth' \
    -passout file:pfx-password -keyout hub.key.enc -out hub.crt
openssl pkcs12 -export -in hub.crt -inkey hub.key.enc -passin file:pfx-password \
    -out hub.pfx -passout file:pfx-password
fp=$(openssl x509 -in hub.crt -outform DER | sha256sum | cut -d' ' -f1 | tr a-f A-F)
[[ $fp =~ ^[A-F0-9]{64}$ ]] || die "Certificate fingerprint unavailable"
printf '%s\n46371\n%s\np2p\n' "$1" "$fp" >relay.txt
chgrp adou-hub hub.pfx pfx-password
chmod 0640 hub.pfx pfx-password
install -m 0644 "$here/adou-hub.service" "$unit"
systemctl daemon-reload
systemctl enable --now adou-hub.service
for attempt in {1..15}; do
    if systemctl is-active --quiet adou-hub.service &&
        ss -H -ltn 'sport = :46371' | grep -q . &&
        ss -H -lun 'sport = :46371' | grep -q . &&
        journalctl -u adou-hub.service -b -n 25 --no-pager | grep -F "ready. Public certificate SHA256 $fp" >/dev/null; then
        echo "Local service ready. Client config: $cfg/relay.txt. External tests still required."
        exit 0
    fi
    sleep 1
done
die "Startup not verified. Inspect adou-hub.service before retrying."
