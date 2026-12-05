# SPDX-License-Identifier: GPL-3.0-only
"""Run one end of the FlashLink direct-path experiment (Python 3.9+)."""

import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import ssl
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit


SDP_LIMIT = 32 * 1024


class Coordinator:
    def __init__(self, url, ca_file, token_file):
        server = urlsplit(url)
        if (server.scheme != "https" or not server.hostname or server.username is not None
                or server.password is not None or server.path not in ("", "/")
                or server.query or server.fragment):
            raise ValueError("--server must be an HTTPS origin")
        self.host = server.hostname
        self.port = server.port or 443
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.context.load_verify_locations(cafile=str(ca_file))
        self.token = token_file.read_text(encoding="ascii").strip()
        if not re.fullmatch("[0-9a-f]{64}", self.token):
            raise ValueError("token file must contain a 64-character lowercase hex token")

    def request(self, method, path, body=None):
        connection = http.client.HTTPSConnection(
            self.host, self.port, timeout=5, context=self.context)
        try:
            connection.request(method, path, body=body,
                               headers={"Authorization": f"Bearer {self.token}",
                                        "Content-Type": "text/plain"})
            response = connection.getresponse()
            if method == "PUT" and response.status == 204:
                return None
            if method == "GET":
                if response.status == 204:
                    return None
                if response.status == 200:
                    payload = response.read(SDP_LIMIT + 1)
                    if not 0 < len(payload) <= SDP_LIMIT:
                        raise ValueError("invalid response size")
                    return payload
            raise ValueError(f"coordinator returned HTTP {response.status} for {method} {path}")
        finally:
            connection.close()

    def leaf_pin(self):
        connection = http.client.HTTPSConnection(
            self.host, self.port, timeout=5, context=self.context)
        try:
            connection.connect()
            return hashlib.sha256(connection.sock.getpeercert(binary_form=True)).hexdigest()
        finally:
            connection.close()


def run(args):
    coordinator = Coordinator(args.server, args.ca_file, args.token_file)
    if args.stats:
        print(json.dumps(json.loads(coordinator.request("GET", "/v1/stats")), indent=2))
        return 0
    room = args.room or (secrets.token_hex(16) if args.role == "host" else "")
    if not re.fullmatch("[0-9a-f]{32}", room):
        raise ValueError("room must be a 32-character lowercase hex ID")
    stun_host = coordinator.host
    if ":" in stun_host:
        stun_host = f"[{stun_host}]"
    stun = args.stun or f"stun:{stun_host}:3478"
    print(f"Room {room}", flush=True)
    if args.prepare_invite:
        invite = {"server": args.server, "stun": stun, "room": room,
                  "token": coordinator.token, "pin": coordinator.leaf_pin(),
                  "mbps": args.mbps, "seconds": args.seconds}
        fd = os.open(args.prepare_invite, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as output:
            json.dump(invite, output)
        print("Saved Android invitation. Start the host with the same --room.")
        return 0
    local_kind, remote_kind = ("offer", "answer") if args.role == "host" else ("answer", "offer")
    with tempfile.TemporaryDirectory(prefix="flashlink-wan-") as temp:
        folder = Path(temp)
        local_sdp = folder / "local.sdp"
        remote_sdp = folder / "remote.sdp"
        command = [str(args.native.resolve()), "--role", args.role, "--signal-dir", temp,
                   "--stun", stun,
                   "--mbps", str(args.mbps), "--seconds", str(args.seconds)]
        process = subprocess.Popen(command)
        try:
            deadline = time.monotonic() + args.setup_timeout
            published = False
            received = False
            while not (published and received):
                if process.poll() is not None:
                    raise RuntimeError(f"probe exited during negotiation ({process.returncode})")
                if time.monotonic() >= deadline:
                    raise TimeoutError("negotiation expired waiting for the peer")
                if not published and local_sdp.is_file():
                    payload = local_sdp.read_bytes()
                    if not 0 < len(payload) <= SDP_LIMIT:
                        raise ValueError("invalid local SDP size")
                    coordinator.request("PUT", f"/v1/rooms/{room}/{local_kind}", payload)
                    published = True
                if not received and (args.role == "client" or published):
                    payload = coordinator.request("GET", f"/v1/rooms/{room}/{remote_kind}")
                    if payload is not None:
                        temporary = folder / "remote.tmp"
                        temporary.write_bytes(payload)
                        os.replace(temporary, remote_sdp)
                        received = True
                if not (published and received):
                    time.sleep(0.5)
            return process.wait(timeout=args.seconds + args.setup_timeout)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", type=Path, help="path to the native probe executable")
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--stats", action="store_true", help="read coordinator counters, then exit")
    actions.add_argument("--prepare-invite", type=Path, metavar="FILE",
                        help="write a private Android invitation, then exit")
    parser.add_argument("--role", choices=("host", "client"), default="host")
    parser.add_argument("--server", required=True, help="HTTPS coordinator origin")
    parser.add_argument("--ca-file", type=Path, required=True, help="trusted coordinator certificate/CA in PEM")
    parser.add_argument("--token-file", type=Path, required=True)
    parser.add_argument("--room", help="room ID (host generates one if omitted)")
    parser.add_argument("--stun", help="defaults to the coordinator host on UDP 3478")
    parser.add_argument("--mbps", type=int, default=10)
    parser.add_argument("--seconds", type=int, default=10)
    parser.add_argument("--setup-timeout", type=int, default=120)
    args = parser.parse_args()
    if not 1 <= args.mbps <= 100 or not 1 <= args.seconds <= 120 or args.setup_timeout <= 0:
        parser.error("expected 1..100 Mbps, 1..120 seconds and a positive setup timeout")
    if args.prepare_invite and args.role != "host":
        parser.error("only the host prepares invitations")
    if not args.prepare_invite and not args.stats and args.native is None:
        parser.error("--native is required to run a probe")
    try:
        return run(args)
    except (OSError, ValueError, RuntimeError, http.client.HTTPException,
            subprocess.TimeoutExpired) as error:
        print(f"Probe failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
