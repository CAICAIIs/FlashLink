#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Run an invitation on one attached test device. ADB is only used for setup and results."""
import argparse
import json
import subprocess
import time
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adb", default="adb")
    parser.add_argument("--device", required=True)
    parser.add_argument("--invite", required=True, type=Path)
    parser.add_argument("--apk", type=Path, help="Install this test APK before running")
    args = parser.parse_args()
    invitation = args.invite.read_bytes()
    if len(invitation) > 8192:
        parser.error("Oversize invitation")
    seconds = int(json.loads(invitation)["seconds"])
    if not 1 <= seconds <= 120:
        parser.error("Invalid test duration")
    prefix = [args.adb, "-s", args.device]

    def command(*argv, **kwargs):
        return subprocess.run([*prefix, *argv], timeout=30, **kwargs)

    package = "org.flashlink.wanprobe"
    if args.apk:
        command("install", "-r", args.apk, check=True)
    command("shell", "am", "force-stop", package, check=True)
    command("shell", "-T", f"run-as {package} sh -c 'mkdir -p files && rm -f files/result.log "
            "&& cat > files/launch.tmp && mv files/launch.tmp files/launch.json'",
            input=invitation, check=True)
    command("shell", "am", "start", "-n", package + "/.ProbeActivity", check=True)
    deadline = time.monotonic() + seconds + 255
    previous = ""
    while time.monotonic() < deadline:
        proc = command("exec-out", f"run-as {package} cat files/result.log", capture_output=True)
        log = proc.stdout.decode("utf-8", errors="replace")
        if proc.returncode == 0 and not log.startswith("cat:") and log != previous:
            print(log[len(previous):] if log.startswith(previous) else log, end="", flush=True)
            previous = log
        if "probe_exit=0" in log.splitlines():
            return
        if any(line.startswith("probe_exit=1") for line in log.splitlines()):
            raise SystemExit(1)
        time.sleep(0.5)
    raise SystemExit("Timed out waiting for the Android probe")


if __name__ == "__main__":
    main()
