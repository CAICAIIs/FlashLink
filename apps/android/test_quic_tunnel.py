# SPDX-License-Identifier: GPL-3.0-only
"""Exercise a debug APK against a local Rust QUIC fixture on a disposable Android emulator.

Run from the repo root after building the debug app, coordinator and quic_probe example.
For --ice use build.py --quic-ice and quic_probe with native-ice. The emulator must
reach the host's ICE candidates. Signaling and STUN stay on local test endpoints.
For a --no-legacy-bridge debug build, pass OUTPUT/no-legacy-bridge as the output
directory. Use --ice for direct QUIC or --turn TEST_TURN_SERVER LOCAL_PRIVATE_IPV4
for forced QUIC relay. Add --ipv6-turn to reach the latter via an emulator-local
IPv6 UDP listener, keeping the signed relay candidate IPv4. Use --mixed-turn
with the same two arguments to verify direct ICE and recovery to a personal relay.
For --compare-turn supply the local test_turn_server executable, a private IPv4
address of this machine (prefer a host-only interface), and wan_bridge. The
emulator must reach that address. Each trial uses new throwaway credentials.
For --compare-packets use an old QUIC host with native-ice but no packet-size
negotiation, and the same local TURN fixture. This compares synthetic, paced
video echo traffic, not a decoder, a live stream or actual rendered frame times.
Use --auto-route with --ice, --legacy-bridge, --compare-ice or --compare-turn
to exercise the default setting on a paired device without a saved override.
Use --compat-mode with --legacy-bridge or --compare-ice to test an explicitly
selected bridge on a host supporting both transports.
Use --silent-bridge with a local private IPv4 address and wan_bridge to drop
all signed direct ICE checks, with no TURN configured.
Use --legacy-service with wan_bridge and a pre-QUIC coordinator binary to
check the default on a dual-capable host behind an old self-hosted service.
For --live-heartbeats use an API 29+ emulator and a pre-ALPN QUIC host.
Compare the same 21 paired TLS heartbeat requests over a fixed QUIC route.
Add --check-live to --ice, --compare-turn or --compare-mixed on API 29+
to verify the persistent stream in the final QUIC room, including after recovery.
For --compare-mixed give the same three arguments as --compare-turn. Compare
direct routes with an optional TURN, then drop ICE checks and interrupt a
live tunnel. Inject decoder windows and encoder acknowledgements into the
production adaptation logic. Check the actual signed path after recovery.
"""
import argparse
import base64
from contextlib import contextmanager, ExitStack
import hashlib
import importlib.util
import ipaddress
from pathlib import Path
import queue
import re
import secrets
import select
import socket
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time

from test_quic_signer import installed_probe

PACKAGE = "dev.flashlink.test.quictunnel"
RUNNER = "com.limelight.FlashLinkQuicTunnelTest"


@contextmanager
def process(argv, stderr=None, *, env=None):
    with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=stderr, text=True, env=env) as child:
        lines = queue.Queue()

        def read():
            for line in child.stdout:
                lines.put(line.strip())
            lines.put(None)

        threading.Thread(target=read, daemon=True).start()
        try:
            yield child, iter(lambda: lines.get(timeout=90), None)
        finally:
            if child.poll() is None:
                child.terminate()


def local_ports():
    for _ in range(32):
        base = 20000 + secrets.randbelow(22000)
        with ExitStack() as stack:
            try:
                for offset in [-8, -5, 0, 21, 9, 10, 11]:
                    kind = socket.SOCK_DGRAM if offset in (9, 10, 11) else socket.SOCK_STREAM
                    sock = stack.enter_context(socket.socket(socket.AF_INET, kind))
                    sock.bind(("127.0.0.1", base + offset))
                udp = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                udp.bind(("127.0.0.1", 0))
                quic = udp.getsockname()[1]
                if abs(quic - base) > 21:
                    return base, quic
            except OSError:
                continue
    raise RuntimeError("Could not reserve local test ports")


@contextmanager
def local_stun(mapped=None):
    # Avoid two full STUN timeouts when measuring the real ICE bridges.
    sys.path.insert(0, str(Path("tools/wan-probe").resolve()))
    try:
        from test_stun_candidates import binding_response
    finally:
        sys.path.pop(0)

    class Handler(socketserver.BaseRequestHandler):
        def handle(self):
            request, sock = self.request
            reply = binding_response(request, mapped or self.client_address)
            if reply:
                sock.sendto(reply, self.client_address)

    with socketserver.UDPServer(("127.0.0.1", 0), Handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield server.server_address[1]
        finally:
            server.shutdown()


@contextmanager
def personal_turn(fixture, ip, observe=None):
    # Only a disposable local TURN server. The executable checks the binding
    # address. Give the emulator the one-use password on a loopback socket,
    # keeping it out of both process arguments and test output.
    password = secrets.token_hex(32)
    with process([fixture.resolve(strict=True), ip]) as (server, lines), socket.socket() as secret:
        server.stdin.write(password + "\n")
        server.stdin.flush()
        port = int(next(lines))
        secret.bind(("127.0.0.1", 0))
        secret.listen(1)
        secret.settimeout(60)
        delivered = threading.Event()

        def serve():
            try:
                with secret.accept()[0] as client:
                    # Keep the emulator's loopback proxy alive until the app
                    # confirms all 64 bytes arrived.
                    client.settimeout(5)
                    client.sendall(password.encode("ascii"))
                    if client.recv(1) == b"1":
                        delivered.set()
                if observe and observe["outage"]:
                    # A second connection to the test-only socket arms the
                    # UDP drop window. The emulator waits for acknowledgement
                    # before timing a reliable write over its existing room.
                    with secret.accept()[0] as trigger:
                        trigger.settimeout(5)
                        observe["drop_until"] = time.monotonic() + 2.0
                        trigger.sendall(b"1")
                        trigger.recv(1)  # Keep the emulator's loopback proxy open until the ACK.
            except OSError:
                pass

        threading.Thread(target=serve, daemon=True).start()
        with ExitStack() as stack:
            if observe is not None:
                port = stack.enter_context(count_turn(ip, port, observe))
            yield ["-e", "turn", f"{ip}:{port}", "-e", "secretPort", str(secret.getsockname()[1])]
        if not delivered.is_set():
            raise AssertionError("emulator did not load local TURN settings")
        server.stdin.write("stop\n")
        server.stdin.flush()
        if server.wait(timeout=5):
            raise RuntimeError("TURN fixture did not exit cleanly")


@contextmanager
def count_turn(ip, port, counts):
    # Only forward the disposable emulator's traffic to the local fixture.
    # Count successful Allocate replies without retaining credentials or data.
    class Handler(socketserver.BaseRequestHandler):
        def handle(self):
            packet, sock = self.request
            if time.monotonic() < counts.get("drop_until", 0):
                if self.client_address == (ip, port):
                    counts["drop_down"] += 1
                elif self.client_address == self.server.peer:
                    counts["drop_up"] += 1
                return
            if self.client_address == (ip, port):
                if not self.server.peer:
                    return
                if packet.startswith(b"\x01\x03"):
                    counts["allocations"] += 1
                sock.sendto(packet, self.server.peer)
            elif self.client_address[0] == ip:
                self.server.peer = self.client_address
                counts["requests"] += 1
                sock.sendto(packet, (ip, port))

    with socketserver.UDPServer((ip, 0), Handler) as proxy:
        proxy.peer = None
        threading.Thread(target=proxy.serve_forever, args=(0.05,), daemon=True).start()
        try:
            yield proxy.server_address[1]
        finally:
            proxy.shutdown()


def silent_answer(fixture, service, sink, base):
    # The normal coordinator verifies both signatures. This host signs a
    # single reachable socket that deliberately never answers an ICE check.
    offer = service.post(service.signed("wait-offer", str(service.now)), 200)
    if offer["client"] != service.client[0] or not offer["data"].startswith("FlashLink-QUIC/1 offer quic-v2 ice-udp\r\n"):
        raise AssertionError("expected a signed direct ICE offer")
    ip, port = sink.getsockname()
    answer = (f"FlashLink-QUIC/1 answer quic-v2 ice-udp {fixture.digest(offer['data'])} {base}\r\n"
              f"a=ice-ufrag:{secrets.token_hex(2)}\r\na=ice-pwd:{secrets.token_hex(11)}\r\n"
              f"a=candidate:1 1 UDP 2130706431 {ip} {port} typ host\r\n"
              "a=end-of-candidates\r\na=ice-options:ice2\r\n")
    service.post(service.signed("answer", answer, offer["session"]), 204)
    sink.settimeout(8)
    if not sink.recv(4096).startswith(b"\x00\x01"):
        raise AssertionError("no direct ICE binding request")
    return offer["session"][:12]


def exercise(adb, args, folder, offset=0, packet_size=None, live=None):
    if args.check_live and args.ice:
        live = "persistent"
    spec = importlib.util.spec_from_file_location("wire", "tools/wan-probe/server/test_paired_transport.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    server = fixture.identity(folder, "server")[1]
    silent = fixture.Exchange(folder, 0) if args.silent_bridge or args.mixed == "ice_no_response" else None
    host = silent.host[1] if silent else fixture.identity(folder, "host")[1]
    base, quic = local_ports()
    runner = [*adb, "shell", "am", "instrument", "-w", "-e", "mode"]
    component = f"{PACKAGE}/{RUNNER}"
    result = subprocess.check_output([*runner, "certificate", component], text=True, timeout=60)
    der = re.search(r"temporary_der=([A-Za-z0-9+/=]+)", result)
    if not der:
        raise RuntimeError("Could not initialize temporary emulator identity")
    client_der = base64.b64decode(der[1], validate=True)
    (folder / "client.pem").write_text(ssl.DER_cert_to_PEM_cert(client_der))
    command = [args.coordinator.resolve(), "--https", "127.0.0.1:0", "--cert", folder / "server.pem",
               "--key", folder / "server.key"]
    with process(command, subprocess.STDOUT) as (_, logs), ExitStack() as stack:
        # Simulated NAT observations use loopback values, always filtered
        # from the production signed candidate list. Real ICE remains intact.
        observed = ("127.0.0.1", 45001) if args.mixed else None
        stun = stack.enter_context(local_stun(observed))
        if args.mixed:
            other = observed if args.mapping == "same" else ("127.0.0.1", 45002)
            alternate = stack.enter_context(local_stun(other))
        turn_args = []
        counts = {"requests": 0, "allocations": 0, "outage": bool(silent), "drop_up": 0, "drop_down": 0}
        if args.turn:
            fixture_path, ip = args.turn
            turn_args = stack.enter_context(personal_turn(Path(fixture_path), ip, counts if args.mixed else None))
            # A separate endpoint from the host STUN fixture. The forced
            # relay client must never contact this address, even on failure.
            forbidden = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            forbidden.bind(("127.0.0.1", 0))
        port = int(next(logs).rsplit(":", 1)[1])
        device = subprocess.check_output([*adb, "reverse", "tcp:0", f"tcp:{port}"], text=True).strip()
        if not device.isdecimal():
            raise RuntimeError("Could not create HTTPS mapping")
        try:
            command = [args.host.resolve(), folder, str(port), f"127.0.0.1:{quic}", str(base)]
            # A dual-capable host may offer the bridge even when we expect
            # an automatic QUIC connection. Only bridge marks its actual use.
            bridge = args.fallback_bridge or args.legacy_bridge
            if args.compat_mode or args.legacy_service or args.silent_bridge:
                command.extend([(bridge or args.compare_ice).resolve(strict=True), str(stun), "compat"])
            elif bridge:
                host_mode = "fallback" if args.fallback_bridge else "legacy"
                command.extend([bridge.resolve(strict=True), str(stun), host_mode])
            elif args.ice:
                command.extend(["--ice", str(stun)])
                if args.mixed:
                    command.append(str(alternate))
            host_cmd = command

            def start_host():
                child, events = rooms.enter_context(process(host_cmd))
                if "registered" not in events:
                    raise RuntimeError("Host did not register")
                return child

            with ExitStack() as rooms:
                previous_ids = set()
                previous_trace = ""
                if silent:
                    sink = rooms.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                    sink.bind((args.silent_bridge[0] if args.silent_bridge else ip, 0))
                    silent.port, silent.now = port, int(time.time()) - 3
                    silent.client = (hashlib.sha256(client_der).hexdigest(), der[1], None)
                    silent.roster = f"{base}\n{silent.client[0]}"
                    silent.poll(fixture.POLL_RELAY)
                else:
                    windows = start_host()
                if offset:
                    time.sleep(offset)
                modes = [("badpin", "rejected")]
                if turn_args and not args.mixed:
                    modes.append(("unsupported" if bridge else "badturn", "rejected"))
                if args.silent_bridge:
                    modes.append(("ice_silent", "bridge"))
                elif bridge:
                    modes.append(("blackhole" if args.fallback_bridge else "legacy", "bridge"))
                elif args.mixed:
                    modes.append(("mixed", "revoked"))
                else:
                    modes.append(("turn" if turn_args else "ice" if args.ice else "direct", "revoked"))
                if args.legacy_bridge and not turn_args and not (args.compat_mode or args.silent_bridge):
                    # Run this negative case after timing the connection. Forced ICE
                    # must stop without creating a second room on an old host.
                    modes.append(("unsupported", "rejected"))
                for mode, expected in modes:
                    command = [*runner, mode, "-e", "port", device, "-e", "quic", str(quic), "-e", "base",
                               str(base), "-e", "host", host, "-e", "server", host if mode == "badpin" else server,
                               "-e", "ice", "1" if args.ice or mode == "unsupported" else "0",
                               "-e", "stun", str(forbidden.getsockname()[1] if turn_args and not args.mixed else stun), *turn_args]
                    if args.mixed:
                        command.extend(["-e", "mixed", args.mixed, "-e", "alternate", str(alternate),
                                        "-e", "mapping", args.mapping])
                    if args.ipv6_turn:
                        command.extend(["-e", "ipv6Turn", "1"])
                    if args.check_quic_only_host and mode == "ice":
                        command.extend(["-e", "checkQuicOnlyHost", "1"])
                    if packet_size:
                        command.extend(["-e", "packetSize", str(packet_size)])
                    # Keep a separate forced-mode negative test on old hosts.
                    if args.auto_route and mode != "unsupported":
                        command.extend(["-e", "autoRoute", "1"])
                    if args.compat_mode and mode == "legacy":
                        command.extend(["-e", "compatMode", "1"])
                    if live and expected == "revoked":
                        command.extend(["-e", "live", live])
                    command.append(component)
                    with process(command) as (probe, lines):
                        if silent and mode in ("mixed", "ice_silent"):
                            previous_ids.add(silent_answer(fixture, silent, sink, base))
                            if counts["requests"]:
                                raise AssertionError("TURN contacted before direct ICE checks")
                            windows = start_host()
                        seen = []
                        for line in lines:
                            seen.append(line)
                            if line == "INSTRUMENTATION_STATUS: cut=direct":
                                if args.mixed != "direct_lost" or previous_ids or counts["requests"]:
                                    raise AssertionError("unexpected interruption or early allocation")
                                # Terminate only the local, short-lived probe. No
                                # graceful CLOSE or roster change reaches Android.
                                windows.terminate()
                                windows.wait(timeout=5)
                                previous_trace = (folder / f"probe-{windows.pid}" / "wan-diagnostics.log").read_text("utf-8")
                                if "bridge_ready path=ice_direct transport=quic-v2" not in previous_trace:
                                    raise AssertionError("host never admitted direct path")
                                previous_ids.update(re.findall(r"id=([0-9a-f]+) event=offer_verified", previous_trace))
                                windows = start_host()
                            if line.startswith("INSTRUMENTATION_STATUS: echo="):
                                print(line, flush=True)
                                windows.stdin.write("revoke\n")
                                windows.stdin.flush()
                        result = next((s for s in seen if s.startswith("INSTRUMENTATION_RESULT: result=")), "")
                        if not result.startswith(f"INSTRUMENTATION_RESULT: result={expected}") or \
                                "INSTRUMENTATION_CODE: -1" not in seen or probe.wait(timeout=5):
                            raise AssertionError((mode, seen))
                        print(mode, result, flush=True)
                        if mode == "mixed" and args.mixed in ("direct", "direct_degraded"):
                            # A successful bitrate correction keeps the original
                            # room. Continued loss should lead to one TURN room.
                            echo, = (s for s in seen if s.startswith("INSTRUMENTATION_STATUS: echo="))
                            fields = dict(part.split("=", 1) for part in echo.split() if "=" in part)
                            direct = args.mixed == "direct"
                            if (fields.get("adaptive_action") != ("stay" if direct else "relay")
                                    or fields.get("adaptive_sets") != ("1" if direct else "2")
                                    or fields.get("path") != ("ice_direct" if direct else "personal_turn")):
                                raise AssertionError("adaptive decision did not match the final path")
                        if mode == "badpin" and counts["requests"]:
                            raise AssertionError("rejected coordinator contacted TURN")
                windows.stdin.write("quit\n")
                windows.stdin.flush()
                if windows.wait(timeout=10):
                    raise RuntimeError("Host did not exit cleanly")
                trace = (folder / f"probe-{windows.pid}" / "wan-diagnostics.log").read_text(encoding="utf-8")
                ids = {line.split(" id=")[1].split()[0] for line in trace.splitlines() if "offer_verified" in line}
                switched = bool(silent) or args.mixed in ("direct_degraded", "direct_lost")
                if ids & previous_ids or len(ids | previous_ids) != (2 if args.fallback_bridge or switched else 1):
                    raise AssertionError("unexpected signed room count")
                waits = (previous_trace + trace).count("event=offer_received_by_wait") + int(bool(silent))
                print(f"host offers={len(ids | previous_ids)} offers_by_wait={waits}", flush=True)
                path = "ice_direct" if args.ice or bridge else "direct_udp"
                if args.mixed:
                    print(f"turn requests={counts['requests']} allocations={counts['allocations']}", flush=True)
                    if args.mixed == "direct" and counts["requests"]:
                        raise AssertionError("direct QUIC contacted TURN")
                    if switched:
                        path = "personal_turn"
                        if counts["allocations"] != 1:
                            raise AssertionError("expected one TURN allocation after handoff")
                    if silent:
                        print(f"outage_ms=2000 drop_up={counts['drop_up']} drop_down={counts['drop_down']}", flush=True)
                        if not counts["drop_up"] or not counts["drop_down"] or counts["allocations"] != 1:
                            raise AssertionError("short outage was not bidirectional or allocated another relay")
                    if not bridge and not silent and f"ice_mapping={args.mapping}" not in previous_trace + trace:
                        raise AssertionError("unexpected host ICE mapping")
                elif turn_args:
                    if select.select([forbidden], [], [], 0)[0]:
                        raise AssertionError("forced relay client contacted STUN")
                    path = "personal_turn"
                if bridge:
                    if (f"path={path} transport=bridge-v1" not in trace or "transport=quic-v2" in trace
                            or "quic_metrics " in trace):
                        raise AssertionError("unexpected bridge transport")
                    return
                stats = [line.split("quic_stats ", 1)[1] for line in trace.splitlines() if "quic_stats " in line]
                # Independent check on Windows for 100 padded, 32 KiB frames + short frame header.
                video = {None: 100, 1024: 3400, 1136: 3100}[packet_size]
                # One capability query, two TCP echo sockets, one extra
                # reliable stream for the outage case and any live reports.
                streams = 3 + int(bool(silent)) + {None: 0, "persistent": 1, "legacy": 21}[live]
                expected = (f"tcp_streams={streams} video_tx={video} video_rx={video} audio_tx=100 audio_rx=100 "
                            "control_tx=100 control_rx=100")
                if args.mixed == "direct_degraded":
                    if "bridge_ready path=ice_direct transport=quic-v2" not in trace or len(stats) != 2:
                        raise AssertionError("missing original direct session")
                    # The first room carried only the two TCP echo sockets.
                    stats.remove(expected.replace(f"tcp_streams={streams}", "tcp_streams=2"))
                if (f"path={path} transport=quic-v2 fallback=none" not in trace or stats != [expected]
                        or "transport=bridge-v1" in trace):
                    raise AssertionError("Host did not report the expected QUIC path and counters exclusively")
                print("host", stats[0], flush=True)
                if args.auto_route:
                    # After a quality handoff both rooms use the same host
                    # process. Read telemetry only from the final signed path.
                    matching = {line.split(" id=")[1].split()[0] for line in trace.splitlines()
                                if f"event=bridge_ready path={path} transport=quic-v2" in line}
                    if len(matching) != 1:
                        raise AssertionError("missing or ambiguous final room")
                    prefix = f" id={matching.pop()} event="
                    final_trace = "\n".join(line for line in trace.splitlines() if prefix in line)
                    metrics = re.search(r"quic_metrics family=ipv[46] mtu=([0-9]+) datagram=([0-9]+) "
                                        r"rtt_us=[0-9]+ lost=[0-9]+ control_drop=0 audio_drop=0 "
                                        r"control_peak=[0-9]+ audio_peak=[0-9]+ video_peak=[0-9]+ "
                                        r"(?:control_wait_us=[0-9]+ audio_wait_us=[0-9]+ video_wait_us=[0-9]+ video_drop=0 "
                                        r"|video_wait_us=[0-9]+ )"
                                        r"video_full=0 video_expired=0 video_oversize=0 video_congestion=0$", final_trace, re.M)
                    if not metrics or int(metrics[1]) < 1200 or int(metrics[2]) < 1101:
                        raise AssertionError("missing or invalid host QUIC metrics")
                    print("host", metrics[0], flush=True)
                return waits
        finally:
            subprocess.run([*adb, "reverse", "--remove", f"tcp:{device}"], check=True)


def compare_heartbeats(adb, args):
    hosts = [("legacy", args.live_heartbeats), ("persistent", args.host)]
    for number in range(1, args.rounds + 1):
        for live, host in (hosts if number % 2 else reversed(hosts)):
            trial = argparse.Namespace(**vars(args))
            trial.host = host
            print(f"round={number} live={live}", flush=True)
            with tempfile.TemporaryDirectory() as tmp:
                exercise(adb, trial, Path(tmp), live=live)


def compare_mixed(adb, args):
    fixture, ip, *baseline = args.compare_mixed or args.mixed_turn
    for number in range(1, args.rounds + 1):
        direct = ["direct", "legacy"] if baseline else ["direct"]
        if number % 2 == 0:
            direct.reverse()
        for mode in [*direct, "ice_no_response", "direct_lost", "direct_degraded"]:
            trial = argparse.Namespace(**vars(args))
            trial.mixed = mode
            trial.mapping = "changed" if mode in ("ice_no_response", "direct_lost") else "same"
            trial.ice = mode != "legacy"
            trial.auto_route = True
            trial.turn = (fixture, ip)
            trial.legacy_bridge = None if trial.ice else Path(baseline[0])
            print(f"round={number} mode={mode} mapping={trial.mapping}", flush=True)
            with tempfile.TemporaryDirectory() as tmp:
                exercise(adb, trial, Path(tmp))


def compare_packets(adb, args):
    old_host, fixture, ip = args.compare_packets
    for number in range(1, args.rounds + 1):
        order = [(Path(old_host), 1024), (args.host, 1136)]
        for path in ("direct_udp", "ice_direct", "personal_turn"):
            for host, size in (order if number % 2 else reversed(order)):
                trial = argparse.Namespace(**vars(args))
                trial.host = host
                trial.ice = path != "direct_udp"
                trial.turn = (fixture, ip) if path == "personal_turn" else None
                print(f"round={number} path={path} expected_packet_size={size}", flush=True)
                with tempfile.TemporaryDirectory() as tmp:
                    exercise(adb, trial, Path(tmp), packet_size=size)


def compare_wait(adb, args):
    # Keep the APK and transport fixed. Only change the two signaling peers.
    old_coordinator, old_host = args.compare_wait

    def run(number, coordinator, host, offset=0):
        trial = argparse.Namespace(**vars(args))
        trial.ice = True
        if coordinator == "old":
            trial.coordinator = old_coordinator
        if host == "old":
            trial.host = old_host
        print(f"round={number} coordinator={coordinator} host={host} mode=ice offset_s={offset}", flush=True)
        with tempfile.TemporaryDirectory() as tmp:
            waits = exercise(adb, trial, Path(tmp), offset)
        # Late arrivals may legitimately land between a timeout and the next heartbeat.
        if not offset and waits != int(coordinator == host == "new"):
            raise AssertionError("unexpected signed wait count in fresh registration trial")

    offsets = args.wait_offsets or [0] * args.rounds
    for number, offset in enumerate(offsets, 1):
        for version in (("old", "new") if number % 2 else ("new", "old")):
            run(number, version, version, offset)
    if not args.wait_offsets:
        run(0, "old", "new")
        run(0, "new", "old")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("emulator")
    parser.add_argument("output", type=Path)
    parser.add_argument("coordinator", type=Path)
    parser.add_argument("host", type=Path)
    parser.add_argument("--auto-route", action="store_true",
                        help="use the paired automatic setting with signed ICE or a legacy bridge")
    parser.add_argument("--check-live", action="store_true",
                        help="check persistent heartbeats in the final ICE or personal TURN room")
    parser.add_argument("--compat-mode", action="store_true",
                        help="use explicit compatibility mode on a dual-capable host with --legacy-bridge or --compare-ice")
    bridge = parser.add_mutually_exclusive_group()
    bridge.add_argument("--ice", action="store_true", help="force signed ICE + QUIC without a configured UDP address")
    bridge.add_argument("--turn", nargs=2, metavar=("TEST_TURN_SERVER", "LOCAL_PRIVATE_IPV4"),
                        help="exercise forced QUIC TURN without a bridge baseline")
    bridge.add_argument("--mixed-turn", nargs=2, metavar=("TEST_TURN_SERVER", "LOCAL_PRIVATE_IPV4"),
                        help="exercise optional QUIC TURN recovery without a bridge baseline")
    parser.add_argument("--ipv6-turn", action="store_true", help="use an IPv6 loopback listener for --turn")
    parser.add_argument("--check-quic-only-host", action="store_true",
                        help="verify a bridge-capable APK rejects compatibility mode on a QUIC-only --ice host")
    bridge.add_argument("--fallback-bridge", type=Path, help="drop QUIC packets and run this local wan_bridge")
    bridge.add_argument("--silent-bridge", nargs=2, metavar=("LOCAL_PRIVATE_IPV4", "WAN_BRIDGE"),
                        help="drop all initial ICE checks and require one new bridge room without TURN")
    bridge.add_argument("--legacy-bridge", type=Path, help="use this local wan_bridge with no QUIC registration")
    bridge.add_argument("--legacy-service", type=Path, metavar="WAN_BRIDGE",
                        help="expect the bridge on a dual-capable host with a pre-QUIC coordinator")
    bridge.add_argument("--live-heartbeats", type=Path, metavar="OLD_HOST",
                        help="compare paired heartbeat reuse with a host lacking the live ALPN")
    bridge.add_argument("--compare-ice", type=Path, help="alternate --ice and --legacy-bridge with this wan_bridge")
    bridge.add_argument("--compare-turn", nargs=3, metavar=("TEST_TURN_SERVER", "LOCAL_PRIVATE_IPV4", "WAN_BRIDGE"),
                        help="compare QUIC and the bridge on forced private TURN using a local test fixture")
    bridge.add_argument("--compare-mixed", nargs=3, metavar=("TEST_TURN_SERVER", "LOCAL_PRIVATE_IPV4", "WAN_BRIDGE"),
                        help="compare optional TURN direct paths, then test silent ICE, loss and quality handoff")
    bridge.add_argument("--compare-packets", nargs=3, metavar=("OLD_HOST", "TEST_TURN_SERVER", "LOCAL_PRIVATE_IPV4"),
                        help="compare QUIC video packet sizes on fixed UDP, ICE and forced private TURN")
    bridge.add_argument("--compare-wait", nargs=2, type=Path, metavar=("OLD_COORDINATOR", "OLD_HOST"),
                        help="compare signaling with --ice on both versions, then test mixed versions")
    timing = parser.add_mutually_exclusive_group()
    timing.add_argument("--rounds", type=int, default=1, help="number of independent paired trials for comparisons")
    timing.add_argument("--wait-offsets", type=float, nargs="+", metavar="SECONDS",
                        help="run one --compare-wait pair per extra delay after registration, skip mixed versions")
    args = parser.parse_args()
    args.mixed = None
    if args.check_quic_only_host and not args.ice:
        parser.error("--check-quic-only-host requires --ice")
    if args.ipv6_turn and not args.turn:
        parser.error("--ipv6-turn requires --turn")
    if args.turn or args.mixed_turn:
        args.ice = True
    if args.check_live and not (args.ice or args.compare_turn or args.compare_mixed):
        parser.error("--check-live requires --ice, --turn, --mixed-turn, --compare-turn or --compare-mixed")
    if args.compat_mode and (args.auto_route or not (args.legacy_bridge or args.compare_ice)):
        parser.error("--compat-mode requires --legacy-bridge or --compare-ice without --auto-route")
    if args.auto_route and not (args.ice or args.legacy_bridge or args.compare_ice or args.compare_turn or args.compare_mixed):
        parser.error("--auto-route requires --ice, --turn, --mixed-turn, --legacy-bridge or a bridge comparison")
    if args.silent_bridge:
        try:
            ip = ipaddress.IPv4Address(args.silent_bridge[0])
        except ipaddress.AddressValueError:
            parser.error("--silent-bridge requires a numeric private IPv4 address")
        if not ip.is_private or ip.is_unspecified or ip.is_loopback:
            parser.error("--silent-bridge requires a local private IPv4 address")
        args.auto_route = args.ice = True
        args.legacy_bridge = Path(args.silent_bridge[1])
    if args.legacy_service:
        args.auto_route, args.legacy_bridge = True, args.legacy_service
    if args.wait_offsets and (not args.compare_wait or not all(0 <= t <= 9 for t in args.wait_offsets)):
        parser.error("--wait-offsets requires --compare-wait and delays between 0 and 9 seconds")
    comparison = (args.compare_ice or args.compare_wait or args.compare_turn or args.compare_mixed
                  or args.compare_packets or args.live_heartbeats or args.silent_bridge)
    if args.rounds < 1 or (args.rounds != 1 and not comparison):
        parser.error("--rounds must be positive and requires a comparison")
    if args.compare_turn:
        args.turn = args.compare_turn[:2]
    with installed_probe(parser, args, PACKAGE, RUNNER) as adb:
        if args.compare_mixed or args.mixed_turn:
            return compare_mixed(adb, args)
        if args.live_heartbeats:
            return compare_heartbeats(adb, args)
        if args.compare_packets:
            return compare_packets(adb, args)
        if args.compare_wait:
            return compare_wait(adb, args)
        for number in range(1, args.rounds + 1):
            order = (True, False) if number % 2 else (False, True)
            baseline = Path(args.compare_turn[2]) if args.compare_turn else args.compare_ice
            for ice in (order if baseline else (args.ice,)):
                trial = argparse.Namespace(**vars(args))
                if baseline:
                    trial.ice = ice
                    trial.legacy_bridge = None if ice else baseline
                    path = " path=personal_turn" if args.compare_turn else " path=ice_direct"
                    if args.compat_mode:
                        trial.auto_route = ice
                    policy = " policy=auto" if trial.auto_route else ""
                    if args.compat_mode and not ice:
                        policy = " policy=compat"
                    print(f"round={number} mode={'ice' if ice else 'legacy'}{path}{policy}", flush=True)
                elif args.silent_bridge:
                    print(f"round={number} mode=ice_silent path=ice_direct policy=auto", flush=True)
                with tempfile.TemporaryDirectory() as tmp:
                    exercise(adb, trial, Path(tmp))


if __name__ == "__main__":
    main()
