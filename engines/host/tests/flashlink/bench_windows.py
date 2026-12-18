# SPDX-License-Identifier: GPL-3.0-only
"""Time Windows engine CLI/management startup without capturing a desktop.

python engines/host/tests/flashlink/bench_windows.py --candidate path/to/FlashLinkStream.exe \
    --baseline path/to/previous/FlashLinkStream.exe --runs 30

Pass Release builds prepared the same way, including stripping. First launch after
copying is reported separately. OS disk/antivirus caches are not reset. These
measurements do not include an encoder, network handshake or time to first frame.
"""

import argparse
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import sys
import tempfile
import time


class ProcessMemoryCounters(ctypes.Structure):
    _fields_ = [
        ("cb", ctypes.c_uint32),
        ("page_faults", ctypes.c_uint32),
        ("peak_working_set", ctypes.c_size_t),
        ("rest", ctypes.c_size_t * 7),
    ]


def peak_memory(process):
    read = ctypes.WinDLL("psapi", use_last_error=True).GetProcessMemoryInfo
    read.argtypes = (ctypes.c_void_p, ctypes.POINTER(ProcessMemoryCounters), ctypes.c_uint32)
    counters = ProcessMemoryCounters()
    counters.cb = ctypes.sizeof(counters)
    # CPython retains the Windows process handle even after the child exits.
    if not read(int(process._handle), ctypes.byref(counters), counters.cb):
        raise ctypes.WinError(ctypes.get_last_error())
    return counters.peak_working_set


class Engine:
    def __init__(self, binary, directory):
        self.profile = directory / "配置 profile"
        self.profile.mkdir(parents=True)
        self.exe = directory / "FlashLinkStream.exe"
        shutil.copyfile(binary, self.exe)
        for dll in binary.parent.glob("*.dll"):
            shutil.copyfile(dll, directory / dll.name)
        self.auth = self.profile / "auth.json"
        self.log = self.profile / "host.log"
        self.config = self.profile / "host.conf"
        apps = self.profile / "apps.json"
        apps.write_text('{"env":{},"apps":[{"name":"Desktop"}]}', encoding="utf-8")
        self.config.write_text(f"file_apps = {apps}\nlog_path = {self.log}\n", encoding="utf-8")
        self.env = dict(os.environ, FLASHLINK_ENGINE_STATE_DIR=str(self.profile))

    def run(self, mode):
        args = [self.exe, self.config, f"credentials_file={self.auth}"]
        if mode == "creds":
            self.auth.write_text('{"keep":true}', encoding="utf-8")
            args += ["--creds", "bench", "test-only"]
        else:
            args += ["--version"]
        start = time.perf_counter_ns()
        with subprocess.Popen(args, cwd=self.exe.parent, env=self.env, stdout=subprocess.DEVNULL,
                              stderr=subprocess.PIPE, creationflags=subprocess.CREATE_NO_WINDOW) as child:
            try:
                _, stderr = child.communicate(timeout=30)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                raise
            ms = (time.perf_counter_ns() - start) / 1e6
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, args, stderr=stderr)
            peak = peak_memory(child)
        if "FlashLink Stream Engine" not in self.log.read_text(encoding="utf-8"):
            raise RuntimeError("Unexpected engine identity")
        if mode == "creds":
            auth = json.loads(self.auth.read_text(encoding="utf-8"))
            digest = hashlib.sha256(("test-only" + auth["salt"]).encode()).digest()
            if not auth["keep"] or auth["username"] != "bench" or auth["password"] != digest[::-1].hex().upper():
                raise RuntimeError("Invalid management credentials")
        return {"ms": round(ms, 3), "peak_working_set_bytes": peak}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--runs", default=30, type=int)
    args = parser.parse_args()
    if sys.platform != "win32" or sys.implementation.name != "cpython" or sys.version_info < (3, 11):
        parser.error("Run on Windows with CPython 3.11+")
    if args.runs < 1:
        parser.error("--runs must be positive")

    # The native profile parser treats '#' as a comment and '=' as a CLI override.
    # Windows sandbox temp paths can contain '#', so use a temporary working copy here.
    if any(token in str(Path.cwd()) for token in ("#", "=")):
        parser.error("Use a working directory whose path contains neither '#' nor '='")
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as root:
        engines = {name: Engine(path.resolve(), Path(root) / name)
                   for name, path in [("baseline", args.baseline), ("candidate", args.candidate)] if path}
        data = {}
        for name, engine in engines.items():
            first = engine.run("version")
            with engine.exe.open("rb") as image:
                digest = hashlib.file_digest(image, "sha256").hexdigest()
            data[name] = {"bytes": engine.exe.stat().st_size, "sha256": digest, "first_version": first}
        for mode in ("version", "creds"):
            samples = {name: [] for name in engines}
            names = list(engines)
            # Warm up each build and alternate order to reduce cache/order effects.
            for i in range(args.runs + 2):
                for name in (names if i % 2 == 0 else reversed(names)):
                    sample = engines[name].run(mode)
                    if i >= 2:
                        samples[name].append(sample)
            for name, rows in samples.items():
                times = sorted(row["ms"] for row in rows)
                data[name][mode] = {
                    "runs": len(rows),
                    "median_ms": round(median(times), 3),
                    "p95_ms": times[math.ceil(0.95 * len(times)) - 1],
                    "median_peak_working_set_bytes": median(row["peak_working_set_bytes"] for row in rows),
                }
        print(json.dumps(data, indent=2))


if __name__ == "__main__":
    main()
