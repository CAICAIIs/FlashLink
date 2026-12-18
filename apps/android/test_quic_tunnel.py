# SPDX-License-Identifier: GPL-3.0-only
"""Exercise a debug APK against the loopback-only Rust QUIC fixture on a disposable Android emulator.

Run from the repo root after building the debug app, coordinator and quic_probe example.
"""
import argparse
import base64
from contextlib import contextmanager, ExitStack
import importlib.util
from pathlib import Path
import queue
import re
import secrets
import socket
import ssl
import subprocess
import tempfile
import threading

from test_quic_signer import installed_probe

PACKAGE = "dev.flashlink.test.quictunnel"
RUNNER = "com.limelight.FlashLinkQuicTunnelTest"


@contextmanager
def process(argv, stderr=None):
    with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, text=True) as child:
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


def exercise(adb, args, folder):
    spec = importlib.util.spec_from_file_location("wire", "tools/wan-probe/server/test_paired_transport.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    server = fixture.identity(folder, "server")[1]
    host = fixture.identity(folder, "host")[1]
    base, quic = local_ports()
    runner = [*adb, "shell", "am", "instrument", "-w", "-e", "mode"]
    component = f"{PACKAGE}/{RUNNER}"
    result = subprocess.check_output([*runner, "certificate", component], text=True, timeout=60)
    der = re.search(r"temporary_der=([A-Za-z0-9+/=]+)", result)
    if not der:
        raise RuntimeError("Could not initialize temporary emulator identity")
    (folder / "client.pem").write_text(ssl.DER_cert_to_PEM_cert(base64.b64decode(der[1], validate=True)))
    command = [args.coordinator.resolve(), "--https", "127.0.0.1:0", "--cert", folder / "server.pem",
               "--key", folder / "server.key"]
    with process(command, subprocess.STDOUT) as (_, logs):
        port = int(next(logs).rsplit(":", 1)[1])
        device = subprocess.check_output([*adb, "reverse", "tcp:0", f"tcp:{port}"], text=True).strip()
        if not device.isdecimal():
            raise RuntimeError("Could not create HTTPS mapping")
        try:
            command = [args.host.resolve(), folder, str(port), f"127.0.0.1:{quic}", str(base)]
            with process(command) as (windows, events):
                if "registered" not in events:
                    raise RuntimeError("Host did not register")
                for mode, expected in (("badpin", "rejected"), ("direct", "revoked")):
                    command = [*runner, mode, "-e", "port", device, "-e", "quic", str(quic), "-e", "base",
                               str(base), "-e", "host", host, "-e", "server", host if mode == "badpin" else server,
                               component]
                    with process(command) as (probe, lines):
                        seen = []
                        for line in lines:
                            seen.append(line)
                            if line.startswith("INSTRUMENTATION_STATUS: echo="):
                                print(line, flush=True)
                                windows.stdin.write("revoke\n")
                                windows.stdin.flush()
                        result = next((s for s in seen if s.startswith("INSTRUMENTATION_RESULT: result=")), "")
                        if not result.startswith(f"INSTRUMENTATION_RESULT: result={expected}") or \
                                "INSTRUMENTATION_CODE: -1" not in seen or probe.wait(timeout=5):
                            raise AssertionError((mode, seen))
                        print(mode, result, flush=True)
                windows.stdin.write("quit\n")
                windows.stdin.flush()
                if windows.wait(timeout=10):
                    raise RuntimeError("Host did not exit cleanly")
                trace = (folder / f"probe-{windows.pid}" / "wan-diagnostics.log").read_text(encoding="utf-8")
                if ("path=direct_udp transport=quic-v2 fallback=none" not in trace or "quic_stats" not in trace
                        or "transport=bridge-v1" in trace):
                    raise AssertionError("Host did not report direct QUIC and its counters exclusively")
                print("host", next(line.split("quic_stats ", 1)[1] for line in trace.splitlines()
                                   if "quic_stats " in line), flush=True)
        finally:
            subprocess.run([*adb, "reverse", "--remove", f"tcp:{device}"], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("emulator")
    parser.add_argument("output", type=Path)
    parser.add_argument("coordinator", type=Path)
    parser.add_argument("host", type=Path)
    args = parser.parse_args()
    with installed_probe(parser, args, PACKAGE, RUNNER) as adb, tempfile.TemporaryDirectory() as tmp:
        exercise(adb, args, Path(tmp))


if __name__ == "__main__":
    main()
