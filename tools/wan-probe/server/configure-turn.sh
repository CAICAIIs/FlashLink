#!/bin/sh
# Set up a private relay on the user's VPS. Credentials stay out of argv and stdout.
set -eu
python3 - "$(dirname "$0")/coturn-relay.conf.sample" "$@" <<'PY'
from ipaddress import IPv4Address
from pathlib import Path
import os
import secrets
import sys
import tempfile

template, *args = sys.argv[1:]
if args[:1] != ["--personal"] or len(args) not in (4, 5):
    sys.exit("Usage: configure-turn.sh --personal LOCAL_IPV4 PUBLIC_IPV4 NEW_DIRECTORY [PORT]")
local, public = map(IPv4Address, args[1:3])
directory = Path(args[3]).resolve()
port = int(args[4]) if len(args) == 5 else 3478
if not 1 <= port <= 65535:
    sys.exit("invalid listening port")
if 49160 <= port <= 49259:
    sys.exit("choose a listening port outside the relay range 49160-49259")
if directory.exists():
    sys.exit("Choose a new directory to keep existing credentials.")

os.umask(0o077)
password = secrets.token_urlsafe(32)
config = Path(template).read_text(encoding="ascii").replace("@LOCAL_IP@", str(local)).replace(
    "@PUBLIC_IP@", str(public)).replace("@PORT@", str(port)).replace("@PASSWORD@", password)
# Publish both private files together.
with tempfile.TemporaryDirectory(dir=directory.parent) as temp:
    ready = Path(temp) / "personal"
    ready.mkdir(mode=0o700)
    (ready / "coturn.conf").write_text(config, encoding="ascii")
    (ready / "client.txt").write_text(
        f"Server: {public}:{port}\nUsername: flashlink\nPassword: {password}\n", encoding="ascii")
    ready.rename(directory)
print(f"Server configuration: {directory / 'coturn.conf'}")
print(f"Private Android settings: {directory / 'client.txt'}")
PY
