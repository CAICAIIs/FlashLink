#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Install a personal FlashLink coordinator and export its public client settings."""

import argparse
import hashlib
import http.client
import ipaddress
import json
import os
from pathlib import Path
import re
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent
CONFIG = Path("/etc/flashlink-personal-signal")
BINARY = Path("/usr/local/lib/flashlink-personal-signal/wan-coordinator")
UNITS = Path("/etc/systemd/system")
TURNSERVER = Path("/usr/bin/turnserver")


def hostname(value):
    if "%" in value:
        raise ValueError("Use a DNS name or an IP address without an interface scope.")
    try:
        addr = ipaddress.ip_address(value)
    except ValueError:
        labels = value.split(".")
        if len(value) > 253 or all(part.isdigit() for part in labels) or not all(
            re.fullmatch(r"[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?", part)
            for part in labels
        ):
            raise ValueError("Supply a hostname or IP address without a scheme, path or port.")
        return value.lower()
    if addr.is_unspecified or addr.is_multicast:
        raise ValueError("Supply the address that clients can connect to.")
    return str(addr)


def endpoint(host, port):
    return f"[{host}]:{port}" if ":" in host else f"{host}:{port}"


def external_stun(value):
    match = re.fullmatch(r"stun:(?:\[([a-fA-F0-9.:]+)\]|([a-zA-Z0-9.-]+))(?::([0-9]+))?", value)
    if not match or (match[1] and ":" not in match[1]):
        raise ValueError("Expected a STUN URI such as stun:turn.example.org:3478.")
    host = hostname(match[1] or match[2])
    port = int(match[3] or 3478)
    if not 1 <= port <= 65535:
        raise ValueError("Invalid external STUN port.")
    return "stun:" + endpoint(host, port)


def profile(directory, host, https_port, stun):
    pem = (directory / "server.pem").read_text(encoding="ascii")
    return {"url": "https://" + endpoint(host, https_port), "stun": stun,
            "certSha256": hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem)).hexdigest(), "caPem": pem}


def prepare(directory, host, https_port, stun, local_stun_port):
    if directory.exists():
        ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER).load_cert_chain(directory / "server.pem", directory / "server.key")
        saved = json.loads((directory / "client.json").read_text(encoding="utf-8"))
        if saved != profile(directory, host, https_port, stun) or (directory / "stun.conf").exists() != bool(local_stun_port):
            raise ValueError("Existing identity or endpoints differ. Keep the saved profile or use a new directory.")
        return

    with tempfile.TemporaryDirectory(dir=directory.parent) as temp:
        ready = Path(temp) / "identity"
        ready.mkdir(mode=0o700)
        # Supply a minimal config so profile generation works even without a system openssl.cnf.
        cfg = Path(temp) / "req.cnf"
        cfg.write_text("[req]\ndistinguished_name=dn\n[dn]\n", encoding="ascii")
        try:
            ipaddress.ip_address(host)
            san = "IP:" + host
        except ValueError:
            san = "DNS:" + host
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-sha256", "-nodes",
                        "-days", "1095", "-config", cfg, "-subj", "/CN=FlashLink",
                        "-addext", "subjectAltName=" + san, "-addext", "basicConstraints=critical,CA:FALSE",
                        "-addext", "keyUsage=critical,digitalSignature,keyEncipherment",
                        "-addext", "extendedKeyUsage=serverAuth",
                        "-keyout", ready / "server.key", "-out", ready / "server.pem"], check=True)
        data = profile(ready, host, https_port, stun)
        (ready / "client.json").write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        if local_stun_port:
            template = (HERE / "coturn-stun.conf.sample").read_text(encoding="ascii")
            (ready / "stun.conf").write_text(template.replace("listening-port=3478\n", f"listening-port={local_stun_port}\n"), encoding="ascii")
        ready.rename(directory)


def unit(description, command, settings):
    return f"""# Managed by FlashLink install-signal.py
[Unit]
Description=FlashLink personal {description}
After=network.target
[Service]
Type=exec
DynamicUser=yes
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
{settings}
ExecStart={command}
Restart=on-failure
RestartSec=3
[Install]
WantedBy=multi-user.target
"""


def publish(path, content, mode):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        tmp = Path(stream.name)
    try:
        tmp.write_bytes(content)
        tmp.chmod(mode)
        tmp.replace(path)
    finally:
        tmp.unlink(missing_ok=True)


def verify_services(host, port, loopback, local_stun_port):
    # Test the pinned certificate and the real handler without requiring NAT loopback.
    context = ssl.create_default_context(cafile=str(CONFIG / "server.pem"))
    expected = ssl.PEM_cert_to_DER_cert((CONFIG / "server.pem").read_text(encoding="ascii"))
    deadline = time.monotonic() + 8
    while True:
        try:
            with socket.create_connection((loopback, port), timeout=1) as conn:
                with context.wrap_socket(conn, server_hostname=host) as tls:
                    if tls.getpeercert(binary_form=True) != expected:
                        raise ValueError("The HTTPS service presented a different pinned certificate.")
                    tls.sendall(b"GET /v2/exchange HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    with http.client.HTTPResponse(tls) as response:
                        response.begin()
                        if response.status != 405:
                            raise ValueError("Unexpected signaling service on the HTTPS port.")
            if local_stun_port:
                family = socket.AF_INET6 if ":" in loopback else socket.AF_INET
                with socket.socket(family, socket.SOCK_DGRAM) as udp:
                    udp.settimeout(0.5)
                    udp.connect((loopback, local_stun_port))
                    transaction = os.urandom(12)
                    udp.send(struct.pack("!HHI", 1, 0, 0x2112a442) + transaction)
                    reply = udp.recv(1024)
                    if reply[:2] != b"\x01\x01" or reply[4:20] != bytes.fromhex("2112a442") + transaction:
                        raise ValueError("Unexpected STUN Binding reply.")
            return
        except OSError as error:
            if time.monotonic() >= deadline:
                raise OSError(f"Local service check failed: {error}. Inspect journalctl -u flashlink-personal-signal -u flashlink-personal-stun.") from error
            time.sleep(.2)


def install(host, https_port, stun, local_stun_port):
    if sys.platform != "linux" or os.geteuid() != 0:
        raise ValueError("Run with sudo on the Linux VPS, or use --prepare DIRECTORY.")
    import fcntl

    coordinator = HERE / "wan-coordinator"
    if not coordinator.is_file():
        raise ValueError("Place the Linux wan-coordinator binary beside this installer.")
    # Validate the bundled binary's architecture and loader before applying an update.
    subprocess.run([coordinator, "--help"], check=True, stdout=subprocess.DEVNULL)
    if local_stun_port and not TURNSERVER.is_file():
        raise ValueError("Install the coturn package or specify an existing --external-stun endpoint.")
    listen = "[::]" if ":" in host or socket.has_dualstack_ipv6() else "0.0.0.0"
    services = {"flashlink-personal-signal.service": unit("signaling",
        f"{BINARY} --https {listen}:{https_port} "
        "--cert ${CREDENTIALS_DIRECTORY}/server.pem --key ${CREDENTIALS_DIRECTORY}/server.key",
        f"LoadCredential=server.pem:{CONFIG}/server.pem\nLoadCredential=server.key:{CONFIG}/server.key")}
    if local_stun_port:
        services["flashlink-personal-stun.service"] = unit("STUN discovery",
            f"{TURNSERVER} -c " "${CREDENTIALS_DIRECTORY}/stun.conf --pidfile=/run/flashlink-personal-stun/turn.pid "
            "--userdb=/run/flashlink-personal-stun/turndb",
            f"RuntimeDirectory=flashlink-personal-stun\nLoadCredential=stun.conf:{CONFIG}/stun.conf")

    with open("/run/lock/flashlink-personal-signal.lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        for name in services:
            path = UNITS / name
            if path.is_symlink() or (path.exists() and not path.read_bytes().startswith(b"# Managed by FlashLink install-signal.py\n")):
                raise ValueError(f"Existing systemd unit {path} is managed separately.")
        prepare(CONFIG, host, https_port, stun, local_stun_port)
        BINARY.parent.mkdir(mode=0o755, exist_ok=True)
        BINARY.parent.chmod(0o755)
        publish(BINARY, coordinator.read_bytes(), 0o755)
        for name, definition in services.items():
            publish(UNITS / name, definition.encode("ascii"), 0o644)
        subprocess.run(["systemctl", "daemon-reload"], check=True)
        subprocess.run(["systemctl", "enable", *services], check=True)
        subprocess.run(["systemctl", "restart", *services], check=True)
        verify_services(host, https_port, "::1" if ":" in host else "127.0.0.1", local_stun_port)
        subprocess.run(["systemctl", "is-active", *services], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", help="public DNS name or IP of the signaling VPS")
    parser.add_argument("--https-port", type=int, default=8443)
    stun_options = parser.add_mutually_exclusive_group()
    stun_options.add_argument("--stun-port", type=int, help="local STUN-only UDP port (default 3479)")
    stun_options.add_argument("--external-stun", help="reuse a STUN service such as stun:turn.example.org:3478")
    parser.add_argument("--prepare", type=Path, help="only generate credentials and profile in DIRECTORY")
    args = parser.parse_args()
    os.umask(0o077)
    host = hostname(args.host)
    local = None if args.external_stun is not None else (3479 if args.stun_port is None else args.stun_port)
    if not 1024 <= args.https_port <= 65535 or (local is not None and not 1024 <= local <= 65535):
        raise ValueError("Service ports must be between 1024 and 65535.")
    stun = external_stun(args.external_stun) if local is None else "stun:" + endpoint(host, local)
    if args.prepare:
        prepare(args.prepare, host, args.https_port, stun, local)
    else:
        install(host, args.https_port, stun, local)
    print("Import the public profile on Windows and Android:", (args.prepare or CONFIG) / "client.json")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        sys.exit(str(e))
