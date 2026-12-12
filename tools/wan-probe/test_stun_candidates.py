# SPDX-License-Identifier: GPL-3.0-only
"""Test ICE gathering and direct paths through simulated NATs on loopback."""
import argparse
import contextlib
import json
from pathlib import Path
import selectors
import socket
import socketserver
import struct
import subprocess
import tempfile
import threading
import time

from test_bridge import DatagramFixture, udp_check


COOKIE = 0x2112A442
LOOP = "127.0.0.1"


def binding_response(request, endpoint):
    if len(request) < 20:
        return None
    kind, size, cookie, tx = struct.unpack_from("!HHI12s", request)
    if (kind, size, cookie) != (1, len(request) - 20, COOKIE):
        return None
    address = int.from_bytes(socket.inet_aton(endpoint[0]), "big") ^ COOKIE
    attr = struct.pack("!HHBBHI", 0x20, 8, 0, 1, endpoint[1] ^ (COOKIE >> 16), address)
    return struct.pack("!HHI12s", 0x101, len(attr), COOKIE, tx) + attr


def wait_for(path, child, deadline):
    while not path.is_file():
        if child.poll() is not None or time.monotonic() >= deadline:
            raise AssertionError(f"Bridge exited or timed out waiting for {path.name}")
        time.sleep(0.015)


def events_seen(directory):
    # The child can still be writing another JSON line.
    lines = (directory / "events").read_bytes().split(b"\n")[:-1]
    return [json.loads(line) for line in lines]


def stages_seen(directory):
    return {event.get("stage") for event in events_seen(directory)}


def run_case(bridge, mode, base):
    with contextlib.ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        selector = stack.enter_context(selectors.DefaultSelector())

        def listener(name, ip=LOOP):
            sock = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            sock.bind((ip, 0))
            selector.register(sock, selectors.EVENT_READ, name)
            return sock

        single_stun = mode == "single_stun_prflx"
        primary = listener("primary")
        stun_args = ["--stun", "stun:%s:%s" % primary.getsockname()]
        if not single_stun:
            alternate = listener("alternate", "127.0.0.2")
            stun_args += ["--stun-alternate", "stun:%s:%s" % alternate.getsockname()]
        blackhole = listener("unroutable")
        mobile_mapped = listener("mobile_mapped")
        host_mapped = listener("host_mapped")
        received = {}
        host_addr = None
        stop = threading.Event()

        def network():
            nonlocal host_addr
            while not stop.is_set():
                for key, _ in selector.select(0.05):
                    sock = key.fileobj
                    packet, source = sock.recvfrom(65535)
                    if key.data in ("primary", "alternate"):
                        mapped = blackhole if mode == "same" or key.data == "primary" else mobile_mapped
                        reply = binding_response(packet, mapped.getsockname())
                        if reply:
                            received[key.data] = source
                            if mode != key.data + "_silent":
                                sock.sendto(reply, source)
                    elif key.data == "unroutable" and single_stun:
                        # Record the host's socket, but drop every check to the advertised port.
                        host_addr = source
                    elif key.data == "mobile_mapped" and "primary" in received:
                        # In the dual-STUN case the host can try this port from the offer.
                        host_addr = source
                        host_mapped.sendto(packet, received["primary"])
                    elif key.data == "host_mapped" and host_addr and source == received.get("primary"):
                        # A destination-dependent NAT sends the client's checks from a
                        # different port than the one observed by the primary STUN server.
                        mobile_mapped.sendto(packet, host_addr)

        thread = threading.Thread(target=network)
        thread.start()
        stack.callback(thread.join)
        stack.callback(stop.set)

        def start(role, port, extra):
            signal_dir = root / role
            signal_dir.mkdir()
            output = stack.enter_context((signal_dir / "events").open("wb"))
            child = subprocess.Popen([bridge, "--role", role, "--base", str(port),
                                      "--signal-dir", signal_dir, *extra], stdout=output)
            stack.callback(child.wait)
            stack.callback(child.kill)
            return signal_dir, child

        client, phone = start("client", base, stun_args)
        wait_for(client / "local.sdp", phone, time.monotonic() + 8)
        offer = (client / "local.sdp").read_text().splitlines()
        srflx = [l for l in offer if l.startswith("a=candidate:") and " typ srflx" in l]
        ports = {int(l.split()[5]) for l in srflx}
        expected = set()
        if mode != "primary_silent":
            expected.add(blackhole.getsockname()[1])
        if not single_stun and mode not in ("same", "alternate_silent"):
            expected.add(mobile_mapped.getsockname()[1])
        assert ports == expected and len(srflx) == len(ports), f"{mode}: incorrect srflx list"
        observers = {"primary"} if single_stun else {"primary", "alternate"}
        assert received.keys() == observers and len(set(received.values())) == 1, (
            f"{mode}: expected one ICE socket across all configured STUN destinations")

        stages = stages_seen(client)
        assert ("stun_primary_observed" in stages) == (mode != "primary_silent")
        assert ("stun_alternate_observed" in stages) == (not single_stun and mode != "alternate_silent")
        assert ("stun_mapping_same" in stages) == (mode == "same")
        assert ("stun_mapping_changed" in stages) == (mode == "different")
        if mode != "different" and not single_stun:
            return

        host_base = base + 80
        media = stack.enter_context(socketserver.UDPServer((LOOP, host_base + 9), DatagramFixture))
        media.tag, media.profile_seconds = mode.encode("ascii"), 0
        worker = threading.Thread(target=media.serve_forever, args=(0.02,))
        worker.start()
        stack.callback(worker.join)
        stack.callback(media.shutdown)
        host, pc = start("host", host_base, ["--sidecar-port", str(base + 110)])

        def deliver(directory, lines):
            temp = directory / "remote.tmp"
            temp.write_bytes(("\r\n".join(lines) + "\r\n").encode())
            temp.replace(directory / "remote.sdp")

        # Eliminate all LAN shortcuts. Only the observed mappings remain in the offer.
        deliver(host, [l for l in offer if not l.startswith("a=candidate:") or l in srflx])
        deadline = time.monotonic() + 15
        wait_for(host / "local.sdp", pc, deadline)
        answer = (host / "local.sdp").read_text().splitlines()
        host_candidate = f"a=candidate:fixture 1 UDP 16777215 {LOOP} {host_mapped.getsockname()[1]} typ srflx"
        rewritten = []
        for line in answer:
            if not line.startswith("a=candidate:"):
                rewritten.append(line)
            elif host_candidate not in rewritten:
                rewritten.append(host_candidate)
        deliver(client, rewritten)
        wait_for(client / "ready", phone, deadline)
        wait_for(host / "ready", pc, deadline)
        udp_check(base + 9, media.tag)
        assert "ice_peer_check_sent" in stages_seen(host)
        if single_stun:
            connected = next(event for event in events_seen(host) if event.get("event") == "connected")
            assert connected["remote_candidate"] == "prflx", "host did not learn the client's new port"
            assert all((peer / "route").read_text() == "ipv4" for peer in (client, host))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bridge", type=Path)
    parser.add_argument("--base", type=int, default=43600)
    args = parser.parse_args()
    scenarios = ("same", "alternate_silent", "primary_silent", "different", "single_stun_prflx")
    for index, scenario in enumerate(scenarios):
        run_case(args.bridge.resolve(), scenario, args.base + index * 160)
        print(f"Passed: {scenario}", flush=True)
