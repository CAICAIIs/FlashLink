# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the compiled bridge pair with isolated, loopback-only GameStream fixtures."""

import argparse
import concurrent.futures
import contextlib
import json
import os
from pathlib import Path
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time


def _expected_host_sources():
    if sys.platform != "darwin":
        return ("127.0.0.2",)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.bind(("127.0.0.2", 0))
            return ("127.0.0.2",)
        except OSError:
            return ("127.0.0.2", "127.0.0.1")


EXPECTED_HOST_SOURCES = _expected_host_sources()


class StreamFixture(socketserver.BaseRequestHandler):
    def handle(self):
        assert self.client_address[0] in EXPECTED_HOST_SOURCES
        with self.request.makefile("rb") as stream:
            body = stream.read()
        self.request.sendall(self.server.tag + body[::-1])


class DatagramFixture(socketserver.BaseRequestHandler):
    def handle(self):
        assert self.client_address[0] in EXPECTED_HOST_SOURCES
        data, sock = self.request
        if data == b"start-video-profile" and self.server.profile_seconds:
            started = time.monotonic()
            for frame in range(60 * self.server.profile_seconds):
                for packet in range(43):
                    sequence = struct.pack("!I", frame * 43 + packet)
                    sock.sendto(sequence + bytes(1196), self.client_address)
                time.sleep(max(0, started + (frame + 1) / 60 - time.monotonic()))
            return
        sock.sendto(self.server.tag + data, self.client_address)


def tcp_check(port, tag, size):
    payload = os.urandom(size)
    with socket.create_connection(("127.0.0.1", port), timeout=20) as sock:
        sock.sendall(payload)
        sock.shutdown(socket.SHUT_WR)
        with sock.makefile("rb") as reply:
            assert reply.read() == tag + payload[::-1], f"broken TCP route on {port}"


def udp_check(port, tag):
    # Datagram boundaries and binary payload must survive the transport.
    payload = os.urandom(1250)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.connect(("127.0.0.1", port))
        sock.settimeout(0.5)
        for _ in range(8):
            sock.send(payload)
            try:
                assert sock.recv(2048) == tag + payload
                return
            except TimeoutError:
                pass
    raise AssertionError(f"no datagram returned on {port}")


def video_check(port, seconds):
    expected = 60 * 43 * seconds
    received = set()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024 * 1024)
        sock.connect(("127.0.0.1", port))
        sock.settimeout(0.5)
        sock.send(b"start-video-profile")
        deadline = time.monotonic() + seconds + 2
        while time.monotonic() < deadline and len(received) < expected:
            try:
                packet = sock.recv(2048)
            except TimeoutError:
                continue
            if len(packet) == 1200:
                received.add(struct.unpack_from("!I", packet)[0])
    print(f"Video fixture at 24.77 Mbps / 60 fps: {len(received)}/{expected} packets")
    assert len(received) >= expected * 0.95, "excessive loopback video loss"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bridge", type=Path)
    parser.add_argument("--client-base", type=int, default=41300)
    parser.add_argument("--host-base", type=int, default=41400)
    parser.add_argument("--video-seconds", type=int, choices=range(1, 31))
    turn = parser.add_mutually_exclusive_group()
    turn.add_argument("--turn-config", type=Path, help="JSON with host, port, username, password for a TURN/UDP service")
    turn.add_argument("--turn-fixture", type=Path, help="local test_turn_server executable")
    parser.add_argument("--turn-on", choices=("client", "host", "both"), default="both",
                        help="which endpoint receives the TURN credentials")
    parser.add_argument("--expect-direct", action="store_true",
                        help="offer TURN in automatic mode and require ICE to prefer a reachable direct path")
    parser.add_argument("--reconnects", type=int, default=0, help="open, send UDP and gracefully close before reopening")
    parser.add_argument("--hold-seconds", type=int, default=0, help="keep transferring beyond the initial allocation lifetime")
    args = parser.parse_args()
    with contextlib.ExitStack() as stack:
        credentials = None
        if args.turn_config:
            credentials = json.loads(args.turn_config.read_text(encoding="utf-8"))
        if args.turn_fixture:
            secret = os.urandom(32).hex()
            server = subprocess.Popen([str(args.turn_fixture.resolve())], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, text=True)
            stack.callback(server.wait)
            stack.callback(server.kill)
            server.stdin.write(secret + "\n")
            server.stdin.flush()
            credentials = {"host": "127.0.0.1", "port": int(server.stdout.readline()),
                           "username": "flashlink-test", "password": secret}
        def serve(server_type, handler, port, tag):
            server = stack.enter_context(server_type(("127.0.0.1", port), handler))
            server.tag = tag
            server.profile_seconds = args.video_seconds
            thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
            thread.start()
            stack.callback(server.shutdown)
            return server.server_address[1]

        sidecar = serve(socketserver.ThreadingTCPServer, StreamFixture, 0, b"session")
        for offset, tag in [(-5, b"https"), (21, b"rtsp")]:
            serve(socketserver.ThreadingTCPServer, StreamFixture, args.host_base + offset, tag)
        for offset in (9, 10, 11):
            serve(socketserver.UDPServer, DatagramFixture, args.host_base + offset, bytes([offset]))

        work = Path(stack.enter_context(tempfile.TemporaryDirectory()))

        def start_pair(client_base, attempt="final"):
            client, host = work / f"client-{client_base}-{attempt}", work / f"host-{client_base}-{attempt}"
            processes = []
            for role, base, path, extra in [
                ("host", args.host_base, host, ["--sidecar-port", str(sidecar)]),
                ("client", client_base, client, []),
            ]:
                path.mkdir()
                if credentials and args.turn_on in (role, "both"):
                    (path / "turn.json").write_text(json.dumps({**credentials, "relayOnly": not args.expect_direct}),
                                                    encoding="utf-8")
                if credentials:
                    # Binding on the same endpoint exposes a usable address to
                    # the peer even with a loopback-only test relay.
                    stun_host = credentials["host"]
                    if ":" in stun_host:
                        stun_host = f"[{stun_host}]"
                    extra += ["--stun", f"stun:{stun_host}:{credentials['port']}"]
                output = stack.enter_context((path / "events.log").open("wb"))
                process = subprocess.Popen([str(args.bridge.resolve()), "--role", role, "--base", str(base),
                                            "--signal-dir", str(path), *extra], stdout=output)
                processes.append(process)
                stack.callback(process.wait)
                stack.callback(process.kill)

            # These paired local test processes exchange their SDP directly in a private directory.
            # The shipped application verifies signatures before publishing remote.sdp.
            deadline = time.monotonic() + 30
            while not all((p / "ready").exists() for p in (host, client)):
                if time.monotonic() > deadline or any(p.poll() is not None for p in processes):
                    for peer in (host, client):
                        print(peer.name, (peer / "events.log").read_text(encoding="utf-8"))
                    raise RuntimeError("bridge pair did not become ready")
                for source, dest in ((client, host), (host, client)):
                    local, remote = source / "local.sdp", dest / "remote.sdp"
                    if local.exists() and not remote.exists():
                        temp = dest / "remote.tmp"
                        temp.write_bytes(local.read_bytes())
                        temp.replace(remote)
                time.sleep(0.01)

            assert (client / "ready").read_text() == f"127.0.0.1:{client_base}"
            for peer in (host, client):
                output = (peer / "events.log").read_text(encoding="utf-8")
                for line in (peer / "local.sdp").read_text().splitlines():
                    if line.startswith(("a=ice-ufrag:", "a=ice-pwd:")):
                        assert line.partition(":")[2] not in output, "ICE credential in bridge output"
                events = [json.loads(line) for line in output.splitlines()]
                stages = {event.get("stage") for event in events}
                assert {"remote_applied", "ice_peer_request_received", "ice_pair_response_received",
                        "channels_open"} <= stages, "Missing signaling or ICE evidence"
                connected = next(event for event in events if event.get("event") == "connected")
                selected = {connected["local_candidate"], connected["remote_candidate"]}
                route = (peer / "route").read_text()
                if credentials and not args.expect_direct:
                    assert "relay" in selected and route == "relay", "TURN did not carry the session"
                else:
                    assert selected <= {"host", "prflx", "srflx"} and route in ("ipv4", "ipv6", "direct")
                if credentials:
                    assert credentials["password"] not in output and not (peer / "turn.json").exists()
                    role = "host" if peer == host else "client"
                    if args.turn_on in (role, "both"):
                        assert any(event.get("stage") == "local_candidate" and event.get("type") == "relay"
                                   for event in events), "TURN allocation was unavailable"
            def stop():
                for peer in (host, client):
                    (peer / "stop").touch()
                for process in processes:
                    assert process.wait(timeout=3) == 0, "bridge failed to stop gracefully"
            return stop

        clients = (args.client_base, args.client_base + 32)
        for attempt in range(args.reconnects):
            stop = start_pair(args.client_base, attempt)
            udp_check(args.client_base + 9, bytes([9]))
            stop()
            print(f"Reconnected and closed {attempt + 1}/{args.reconnects}", flush=True)
        for client_base in clients:
            stack.callback(start_pair(client_base))

        with concurrent.futures.ThreadPoolExecutor() as pool:
            tasks = [pool.submit(tcp_check, base + off, tag, n) for base in clients
                     for off, tag, n in [(-8, b"session", 1500), (-5, b"https", 8192),
                                         (-5, b"https", 512000), (21, b"rtsp", 90)]]
            tasks += [pool.submit(udp_check, base + off, bytes([off])) for base in clients for off in (9, 10, 11)]
            for task in tasks:
                task.result()
        if args.video_seconds:
            video_check(args.client_base + 9, args.video_seconds)
        deadline = time.monotonic() + args.hold_seconds
        while time.monotonic() < deadline:
            time.sleep(min(5, deadline - time.monotonic()))
            for base in clients:
                udp_check(base + 9, bytes([9]))
        if args.hold_seconds:
            print(f"Both sessions continued forwarding for {args.hold_seconds}s", flush=True)
        for off in (0, 1):
            with socket.socket() as sock:
                assert sock.connect_ex(("127.0.0.1", args.client_base + off)) != 0, "pairing or management port exposed"
    print("Both sessions passed TCP half-close, concurrent stream and datagram isolation checks.")


if __name__ == "__main__":
    main()
