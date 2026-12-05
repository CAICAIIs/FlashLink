#!/bin/sh
# Run as the service account. Keep credentials out of process arguments and stdout.
set -eu
python3 - "$(dirname "$0")/coturn-relay.conf.sample" "$@" <<'PY'
from ipaddress import IPv4Address
from pathlib import Path
import os
import secrets
import sys
import tempfile

template, *args = sys.argv[1:]
personal = args[:1] == ["--personal"]
if personal:
    args = args[1:]
required = 3 if personal else 4
if len(args) not in (required, required + 1):
    sys.exit("Usage:\n  configure-turn.sh LOCAL_IPV4 PUBLIC_IPV4 SECRET_FILE CONFIG_OUT [PORT]\n"
             "  configure-turn.sh --personal LOCAL_IPV4 PUBLIC_IPV4 NEW_DIRECTORY [PORT]")
local, public = map(IPv4Address, args[:2])
port = int(args[required]) if len(args) > required else 3478
if not 1 <= port <= 65535:
    sys.exit("invalid listening port")
config = Path(template).read_text(encoding="ascii").replace("@LOCAL_IP@", str(local)).replace(
    "@PUBLIC_IP@", str(public)).replace("@PORT@", str(port))
os.umask(0o077)

if personal:
    directory = Path(args[2]).resolve()
    if directory.exists():
        sys.exit("Choose a new directory to keep existing credentials.")
    password = secrets.token_urlsafe(32)
    config = config.replace("use-auth-secret\n", f"lt-cred-mech\nuser=flashlink:{password}\n")
    # Publish both files together. The staging directory and both files are private.
    with tempfile.TemporaryDirectory(dir=directory.parent) as temp:
        ready = Path(temp) / "personal"
        ready.mkdir(mode=0o700)
        (ready / "coturn.conf").write_text(config, encoding="ascii")
        (ready / "client.txt").write_text(
            f"Server: {public}:{port}\nUsername: flashlink\nPassword: {password}\n", encoding="ascii")
        ready.rename(directory)
    print(f"Server configuration: {directory / 'coturn.conf'}")
    print(f"Private Android settings: {directory / 'client.txt'}")
else:
    secret_file, output = map(Path, args[2:4])
    if output.resolve() == secret_file.resolve():
        sys.exit("use separate paths for the secret and configuration")
    secret = secret_file.read_text(encoding="ascii").strip()
    if not 32 <= len(secret) <= 256 or not all(c in "0123456789abcdefABCDEF" for c in secret):
        sys.exit("generate a hex secret with openssl rand -hex 32")
    with tempfile.NamedTemporaryFile(mode="w", encoding="ascii", dir=output.parent,
                                     delete=False) as f:
        temp = Path(f.name)
        try:
            f.write(config + "\nstatic-auth-secret=" + secret + "\n")
            f.flush()
            os.fsync(f.fileno())
            os.replace(temp, output)
        finally:
            temp.unlink(missing_ok=True)
PY
