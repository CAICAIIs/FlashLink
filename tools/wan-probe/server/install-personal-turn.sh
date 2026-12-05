#!/bin/sh
# Dedicated Debian/Ubuntu VPS with the distribution's coturn system service.
set -eu
umask 077

fail() { echo "$*" >&2; exit 1; }
[ "$#" -eq 2 ] || [ "$#" -eq 3 ] || fail "Usage: sudo sh install-personal-turn.sh LOCAL_IPV4 PUBLIC_IPV4 [PORT]"
[ "$(id -u)" -eq 0 ] || fail "Run as root to configure the coturn system service."
dir=/etc/flashlink-personal-turn
active=/etc/turnserver.conf
port=${3:-3478}
exec 9>/run/lock/flashlink-personal-turn.lock
flock -n 9 || fail "Another personal TURN installation is running."

fragment=$(systemctl show -p FragmentPath --value coturn.service)
case "$fragment" in
    /lib/systemd/system/coturn.service|/usr/lib/systemd/system/coturn.service) ;;
    *) fail "Install the distribution's coturn system service first." ;;
esac
overrides=$(systemctl show -p DropInPaths --value coturn.service)
[ -z "$overrides" ] || fail "This coturn service has custom overrides. Use its existing TURN account."
[ -f "$active" ] && [ ! -L "$active" ] || fail "Expected the package configuration at $active."
python3 - "$1" <<'PY'
from ipaddress import IPv4Address
import socket
import sys

local = IPv4Address(sys.argv[1])
if local.is_unspecified:
    sys.exit("Use the IPv4 address of the VPS network interface.")
try:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.bind((str(local), 0))
except OSError as error:
    sys.exit(f"Cannot bind to the local IPv4 address: {error}")
PY

# Only replace a stock package configuration. An interrupted install can reuse
# its original private files, including after the active file was switched.
if [ ! -f "$dir/coturn.conf" ] || ! cmp -s "$active" "$dir/coturn.conf"; then
    stock=$(dpkg-query -W -f='${Conffiles}\n' coturn | awk '$1 == "/etc/turnserver.conf" {print $2}')
    actual=$(md5sum "$active" | cut -d' ' -f1)
    [ -n "$stock" ] && [ "$actual" = "$stock" ] || fail "Existing coturn configuration detected. Use its existing TURN account."
    if [ -f /var/lib/turn/turndb ]; then
        python3 - <<'PY'
import sqlite3
import sys

with sqlite3.connect("file:/var/lib/turn/turndb?mode=ro", uri=True) as db:
    for name, in db.execute("SELECT name FROM sqlite_master WHERE type='table'"):
        if name.startswith("sqlite_"):
            continue
        table = '"' + name.replace('"', '""') + '"'
        if db.execute(f"SELECT 1 FROM {table} LIMIT 1").fetchone():
            sys.exit("Existing coturn database settings detected. Use the existing service.")
PY
    fi
fi

if [ ! -d "$dir" ]; then
    sh "$(dirname "$0")/configure-turn.sh" --personal "$1" "$2" "$dir" "$port"
fi
for setting in "listening-ip=$1" "external-ip=$2/$1" "listening-port=$port"; do
    grep -Fxq -- "$setting" "$dir/coturn.conf" || fail "Saved personal TURN settings differ. Original credentials were preserved."
done
[ -s "$dir/client.txt" ] || fail "The saved private client settings are missing."
if ! cmp -s "$active" "$dir/coturn.conf"; then
    staging=$(mktemp /etc/.flashlink-turn.XXXXXX)
    trap 'rm -f "$staging"' EXIT
    install -o root -g turnserver -m 640 "$dir/coturn.conf" "$staging"
    # Stop before swapping the config so a retry always starts the right one.
    systemctl stop coturn.service
    mv -f "$staging" "$active"
fi
systemctl enable --now coturn.service
systemctl is-active --quiet coturn.service
echo "TURN is running. Read the three private Android settings with: sudo cat $dir/client.txt"
