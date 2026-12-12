# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the compiled bridge pair with isolated, loopback-only GameStream fixtures."""

import argparse
import concurrent.futures
import contextlib
import json
import os
from pathlib import Path
import select
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time


class StreamFixture(socketserver.BaseRequestHandler):
    def handle(self):
        assert self.client_address[0] == self.server.expected_peer
        with self.request.makefile("rb") as stream:
            body = stream.read()
        self.request.sendall(self.server.tag + body[::-1])


class DatagramFixture(socketserver.BaseRequestHandler):
    def handle(self):
        assert self.client_address[0] == "127.0.0.2"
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


class RelayPath(socketserver.BaseRequestHandler):
    """Only the client's actual TURN allocation can reach the fixture host."""

    def handle(self):
        packet, sock = self.request
        if self.server.host is None:
            return  # The host may send its first check before publishing the answer.
        if self.client_address == self.server.relay:
            sock.sendto(packet, self.server.host)
        elif self.client_address == self.server.host:
            sock.sendto(packet, self.server.relay)
        else:
            self.server.direct_blocked.set()


def restricted_sdp(sdp, path, offer):
    # Use one loopback mapping for each direction. Hide LAN addresses and expose
    # only the real TURN allocation to the host and a filtered endpoint to the
    # client. The socket behind the host's IPv4 candidate also accepts loopback.
    lines = sdp.decode().splitlines()
    kind = "relay" if offer else "host"
    candidate = next((line.split() for line in lines if line.startswith("a=candidate:")
                      and f" typ {kind}" in line and ":" not in line.split()[4]), None)
    assert candidate, f"fixture requires an IPv4 {kind} candidate"
    endpoint = ("127.0.0.1", int(candidate[5]))
    if offer:
        assert candidate[4] == "127.0.0.1"
        path.relay = endpoint
    else:
        path.host = endpoint
    candidate[4:6] = ["127.0.0.1", str(path.server_address[1])]
    rewritten = [line for line in lines if not line.startswith("a=candidate:") and line != "a=end-of-candidates"]
    rewritten.extend([" ".join(candidate), "a=end-of-candidates"])
    return ("\r\n".join(rewritten) + "\r\n").encode()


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
    parser.add_argument("--player", type=Path,
                        help="exercise encrypted RTSP through the bridge with a built Windows player (requires cryptography)")
    parser.add_argument("--client-base", type=int, default=41300)
    parser.add_argument("--host-base", type=int, default=41400)
    parser.add_argument("--windows-pairing", action="store_true",
                        help="exercise the temporary pairing bridge and reconnect with a Windows loopback port offset")
    parser.add_argument("--video-seconds", type=int, choices=range(1, 31))
    turn = parser.add_mutually_exclusive_group()
    turn.add_argument("--turn-config", type=Path, help="JSON with host, port, username, password for a TURN/UDP service")
    turn.add_argument("--turn-fixture", type=Path, help="local test_turn_server executable")
    parser.add_argument("--turn-on", choices=("client", "host", "both"), default="both",
                        help="which endpoint receives the TURN credentials")
    policy = parser.add_mutually_exclusive_group()
    policy.add_argument("--expect-direct", action="store_true",
                        help="offer TURN in automatic mode and require ICE to prefer a reachable direct path")
    policy.add_argument("--expect-fallback", action="store_true",
                        help="block the direct path and require automatic fallback to the client TURN fixture")
    parser.add_argument("--reconnects", type=int, default=0, help="open, send UDP and gracefully close before reopening")
    parser.add_argument("--hold-seconds", type=int, default=0, help="keep transferring beyond the initial allocation lifetime")
    args = parser.parse_args()
    if args.player:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "win-player"))
        from test_encrypted_rtsp import check_handshake
    local_client_turn = args.turn_fixture and args.turn_on == "client" and (args.windows_pairing or args.expect_fallback)
    restricted = local_client_turn and not args.expect_direct
    if args.expect_fallback and not local_client_turn:
        parser.error("--expect-fallback requires --turn-fixture and --turn-on client")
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
        tcp_servers = []

        def serve(server_type, handler, port, tag):
            server = stack.enter_context(server_type(("127.0.0.1", port), handler))
            server.tag = tag
            server.profile_seconds = args.video_seconds
            if handler == StreamFixture:
                tcp_servers.append(server)
            thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
            thread.start()
            stack.callback(server.shutdown)
            return server.server_address[1]

        sidecar = serve(socketserver.ThreadingTCPServer, StreamFixture, 0, b"session")
        if args.windows_pairing:
            serve(socketserver.ThreadingTCPServer, StreamFixture, args.host_base, b"http")
        for offset, tag in [(-5, b"https"), (21, b"rtsp")]:
            if args.player and offset == 21:
                continue
            serve(socketserver.ThreadingTCPServer, StreamFixture, args.host_base + offset, tag)
        for offset in (9, 10, 11):
            serve(socketserver.UDPServer, DatagramFixture, args.host_base + offset, bytes([offset]))

        work = Path(stack.enter_context(tempfile.TemporaryDirectory()))

        def start_pair(client_base, attempt="final", pairing=False):
            client, host = work / f"client-{client_base}-{attempt}", work / f"host-{client_base}-{attempt}"
            processes = []
            lifetime = stack.enter_context(contextlib.ExitStack())
            stun_probe = None
            if restricted and not args.expect_fallback:
                stun_probe = lifetime.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                stun_probe.bind(("127.0.0.1", 0))
            if restricted:
                relay_path = lifetime.enter_context(socketserver.UDPServer(("127.0.0.1", 0), RelayPath))
                relay_path.host = relay_path.relay = None
                relay_path.direct_blocked = threading.Event()
                threading.Thread(target=relay_path.serve_forever, args=(0.02,), daemon=True).start()
                lifetime.callback(relay_path.shutdown)
            for server in tcp_servers:
                server.expected_peer = "127.0.0.1" if pairing else "127.0.0.2"
            for role, base, path, extra in [
                ("host", args.host_base, host, ["--sidecar-port", str(sidecar)]),
                ("client", client_base, client, []),
            ]:
                path.mkdir()
                if pairing:
                    extra += ["--allow-pair", "1"]
                if args.windows_pairing and role == "client":
                    base = args.host_base
                    extra += ["--local-base", str(client_base)]
                if credentials and args.turn_on in (role, "both"):
                    relay_only = not (args.expect_direct or args.expect_fallback)
                    (path / "turn.json").write_text(json.dumps({**credentials, "relayOnly": relay_only}),
                                                    encoding="utf-8")
                if stun_probe is not None and role == "client":
                    extra += ["--stun", f"stun:127.0.0.1:{stun_probe.getsockname()[1]}"]
                elif credentials and not local_client_turn:
                    # Binding on the same endpoint exposes a usable address to
                    # the peer even with a loopback-only test relay.
                    stun_host = credentials["host"]
                    if ":" in stun_host:
                        stun_host = f"[{stun_host}]"
                    extra += ["--stun", f"stun:{stun_host}:{credentials['port']}"]
                output = lifetime.enter_context((path / "events.log").open("wb"))
                process = subprocess.Popen([str(args.bridge.resolve()), "--role", role, "--base", str(base),
                                            "--signal-dir", str(path), *extra], stdout=output)
                processes.append(process)
                lifetime.callback(process.wait)
                lifetime.callback(process.kill)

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
                        sdp = local.read_bytes()
                        if restricted and source == client and not args.expect_fallback:
                            candidates = [line for line in sdp.splitlines() if line.startswith(b"a=candidate:")]
                            assert candidates and all(b" typ relay" in line for line in candidates), "relay-only leaked direct addresses"
                        if restricted:
                            sdp = restricted_sdp(sdp, relay_path, source == client)
                        temp.write_bytes(sdp)
                        temp.replace(remote)
                time.sleep(0.01)

            assert (client / "ready").read_text() == f"127.0.0.1:{client_base}"
            if stun_probe is not None:
                assert not select.select([stun_probe], [], [], 0)[0], "relay-only contacted the STUN server"
            if restricted:
                assert relay_path.direct_blocked.is_set() == args.expect_fallback, "unexpected direct check policy"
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
                lifetime.close()
            return stop

        clients = (args.client_base, args.client_base + 32)
        if args.windows_pairing:
            stop = start_pair(args.client_base, "pair", pairing=True)
            for offset, tag in [(-8, b"session"), (0, b"http"), (-5, b"https")]:
                tcp_check(args.client_base + offset, tag, 1500)
            stop()
            print("Temporary pairing bridge passed consent, HTTP and HTTPS on the offset ports.", flush=True)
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
                                         (-5, b"https", 512000), (21, b"rtsp", 90)] if off != 21 or not args.player]
            tasks += [pool.submit(udp_check, base + off, bytes([off])) for base in clients for off in (9, 10, 11)]
            for task in tasks:
                task.result()
        if args.video_seconds:
            video_check(args.client_base + 9, args.video_seconds)
        if args.player:
            check_handshake(args.player.resolve(), host_port=args.host_base + 21, client_port=args.client_base + 21)
            print("Windows player accepted encrypted RTSP through PLAY over the bridge.", flush=True)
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
