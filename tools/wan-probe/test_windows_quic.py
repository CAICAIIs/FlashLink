# SPDX-License-Identifier: GPL-3.0-only
"""Run the Windows paired client against a local signed Windows host fixture.

Run from the repo root. See docs/wan-default-windows.md for build instructions.
The client is the flashlink-host test executable built with native-ice. No
desktop capture, real relay credentials, or configured signaling service.
"""
from contextlib import ExitStack
import argparse
import csv
import ipaddress
import json
import os
from pathlib import Path
import secrets
import select
import socket
import subprocess
import sys
import tempfile
import time

from server import test_paired_transport as wire

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "apps" / "android"))
from test_quic_tunnel import count_turn, local_ports, local_stun, process, silent_answer

STAGES = ("locate_ms", "capabilities_ms", "gather_ms", "offer_ms", "answer_ms",
          "ice_nomination_ms", "quic_handshake_ms", "direct_attempt_ms")


def stage_times(fields, ready_ms, silent):
    """Only successful paired QUIC rooms expose ICE and handshake timings."""
    expected = set(STAGES[:-1]) if fields["transport"] == "quic-v2" else {"locate_ms"}
    if silent:
        expected.add("direct_attempt_ms")
    elapsed = int(fields["tunnel_ready_ms"])
    if not expected.issubset(fields) or not 0 <= elapsed <= int(ready_ms):
        raise AssertionError(fields)
    if any(not fields[key].isdecimal() for key in STAGES if key in fields):
        raise AssertionError(fields)
    if sum(int(fields.get(key, 0)) for key in STAGES) > elapsed:
        raise AssertionError("overlapping tunnel stages")
    return [fields.get(key, "") for key in STAGES]


def send(child, command):
    child.stdin.write(command + "\n")
    child.stdin.flush()


def echo(port, stream, size, count):
    times = []
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM if stream else socket.SOCK_DGRAM) as sock:
        sock.settimeout(5)
        sock.connect(("127.0.0.1", port))
        if stream:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        for i in range(count):
            data = bytes([i]) * size
            start = time.perf_counter_ns()
            sock.sendall(data)
            reply = sock.recv(size + 1)
            while stream and 0 < len(reply) < size:
                chunk = sock.recv(size - len(reply))
                if not chunk:
                    raise AssertionError("early EOF")
                reply += chunk
            times.append((time.perf_counter_ns() - start) // 1000)
            if reply != data:
                raise AssertionError("unexpected echo payload")
    return sorted(times)[(95 * count - 1) // 100]


def trial(args, case, folder, media=None):
    server = wire.identity(folder, "server")[0]
    peer = wire.Exchange(folder, 0)
    base, endpoint = local_ports()
    counts = {"requests": 0, "allocations": 0}
    command = [args.coordinator, "--https", "127.0.0.1:0", "--cert", folder / "server.pem",
               "--key", folder / "server.key"]
    with process(command, subprocess.STDOUT) as (_, logs), ExitStack() as rooms:
        port = int(next(logs).rsplit(":", 1)[1])
        stun = rooms.enter_context(local_stun())
        host_cmd = [args.host, folder, str(port), f"127.0.0.1:{endpoint}", str(base),
                    args.bridge, str(stun), "legacy" if case == "legacy" else "compat"]

        def start_host():
            host, events = rooms.enter_context(process(host_cmd))
            if "registered" not in events:
                raise RuntimeError("host failed to register")
            return host

        silent = case in ("silent", "silent_relay")
        if silent:
            sink = rooms.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            sink.bind((args.ip, 0))
            peer.port, peer.now = port, int(time.time()) - 3
            peer.roster = f"{base}\n{peer.client[0]}"
            peer.poll(wire.POLL_RELAY)
        else:
            host = start_host()
        forced = case in ("relay", "compat_relay", "badturn")
        if forced or case in ("backup", "badcert", "badpin", "silent_relay"):
            turn, lines = rooms.enter_context(process([args.turn, args.ip]))
            password = secrets.token_hex(32)
            send(turn, password)
            relay_port = rooms.enter_context(count_turn(args.ip, int(next(lines)), counts))
            (folder / "turn.json").write_text(json.dumps({
                "host": args.ip, "port": relay_port, "username": "flashlink-test",
                "password": "wrong" if case == "badturn" else password,
                "enabled": True, "relay_only": forced,
            }))
        if forced:
            forbidden = rooms.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            forbidden.bind(("127.0.0.1", 0))
            stun = forbidden.getsockname()[1]
        profile = folder / "client-profile.json"
        profile.write_text(json.dumps({
            "url": f"https://127.0.0.1:{port}", "stun": f"stun:127.0.0.1:{stun}",
            "certSha256": peer.host[0] if case == "badpin" else server,
            "caPem": (folder / ("host.pem" if case == "badpin" else "server.pem")).read_text(),
        }))
        env = dict(os.environ, FLASHLINK_TEST_CASE=case, FLASHLINK_TEST_DIR=str(folder),
                   FLASHLINK_TEST_BRIDGE=str(args.bridge.resolve()), FLASHLINK_WAN_CONFIG=str(profile))
        child, lines = rooms.enter_context(process(
            [args.client, "windows_paired_probe", "--ignored", "--nocapture"], env=env))
        if silent:
            silent_answer(wire, peer, sink, base)
            host = start_host()
        message = next((line.split("win_probe ", 1)[1] for line in lines if "win_probe " in line), "")
        reject = case in ("badpin", "badcert", "badturn")
        if reject:
            if message != "rejected":
                raise AssertionError((case, message))
        else:
            status, ready, local, offset, *selection = message.split()
            local = int(local)
            fields = dict(item.split("=", 1) for item in selection)
            reason = {"compat": "compatibility", "compat_relay": "compatibility",
                      "legacy": "quic_description_host_unavailable",
                      "legacy_signal": "quic_description_host_unavailable",
                      "silent": "ice_no_response", "silent_relay": "ice_no_response"}.get(case, "none")
            if status != "ready" or local != base + int(offset) or fields["fallback"] != reason:
                raise AssertionError((case, message))
            echo(local - 5, True, 64, 1)
            tcp = echo(local + 21, True, 80, 100)
            video = echo(local + 9, False, 1024, 100)
            control = echo(local + 10, False, 80, 100)
            audio = echo(local + 11, False, 80, 100)
            loaded = media.run(local) if media else []
            if fields["transport"] == "quic-v2":
                send(host, "revoke")
                send(child, "revoked")
            else:
                send(child, "close")
        if child.wait(timeout=20):
            raise AssertionError(f"client failed in {case}")
        if forced and select.select([forbidden], [], [], 0)[0]:
            raise AssertionError("forced TURN unexpectedly used STUN")
        allocated = case in ("relay", "compat_relay", "silent_relay")
        if counts["allocations"] != int(allocated) or (not allocated and case != "badturn" and counts["requests"]):
            raise AssertionError((case, counts))
        send(host, "quit")
        if host.wait(timeout=12):
            raise RuntimeError("host shutdown failed")
        if reject:
            blanks = 5 + len(STAGES) + (len(media.columns) if media else 0)
            return ["rejected", "", "", counts["requests"], counts["allocations"]] + [""] * blanks
        return [fields["transport"], fields["path"], reason, counts["requests"], counts["allocations"],
                ready, tcp, video, control, audio, *stage_times(fields, ready, silent), *loaded]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("client", "coordinator", "host", "bridge", "turn"):
        parser.add_argument(name, type=Path)
    parser.add_argument("ip", help="local private IPv4 for the disposable TURN server")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--media-seconds", type=int, default=0,
                        help="also replay synthetic H.264, Opus and control concurrently (requires PyAV)")
    cases = ["direct", "compat", "legacy", "backup", "relay", "compat_relay",
             "silent", "silent_relay", "badpin", "badcert", "badturn"]
    # Pass a v1.3 coordinator as the regular coordinator argument for legacy_signal.
    parser.add_argument("--cases", nargs="+", choices=[*cases, "legacy_signal"], default=cases)
    args = parser.parse_args()
    ip = ipaddress.IPv4Address(args.ip)
    if not ip.is_private or ip.is_loopback or ip.is_unspecified:
        parser.error("expected a private interface on this machine")
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as test:
        test.bind((args.ip, 0))
    media = None
    if args.media_seconds:
        if not 1 <= args.media_seconds <= 60:
            parser.error("expected 1-60 seconds for the in-memory clip")
        from media_probe import MediaProbe
        media = MediaProbe(args.media_seconds)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["round", "case", "transport", "path", "fallback", "turn_requests", "allocations",
                     "ready_ms", "tcp_p95_us", "video_p95_us", "control_p95_us", "audio_p95_us",
                     *STAGES, *(media.columns if media else [])])
    for i in range(args.rounds):
        for case in args.cases if i % 2 == 0 else reversed(args.cases):
            with tempfile.TemporaryDirectory() as tmp:
                writer.writerow([i + 1, case, *trial(args, case, Path(tmp), media)])
                sys.stdout.flush()
    if media and media.incomplete:
        raise SystemExit("incomplete media replay, see CSV for affected trials")


if __name__ == "__main__":
    main()
