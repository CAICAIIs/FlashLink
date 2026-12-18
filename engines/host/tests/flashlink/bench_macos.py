# SPDX-License-Identifier: GPL-3.0-only
"""Measure the macOS host CLI without capture, pairing or elevated privileges.

python3 engines/host/tests/flashlink/bench_macos.py --candidate path/to/FlashLinkStream \
    --baseline path/to/previous/FlashLinkStream --runs 20

Use comparable Release binaries. The first invocation is reported separately.
Disk caches are not flushed. CLI startup does not measure time to first frame.
"""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import signal
from statistics import median
import subprocess
import sys
import tempfile
import time


def measure(command, directory, env):
    # Reap this exact PID once. RUSAGE_CHILDREN would reuse earlier peak RSS.
    start = time.perf_counter_ns()
    with subprocess.Popen(command, cwd=directory, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, start_new_session=True) as child:
        try:
            signal.alarm(20)
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        except BaseException:
            if child.returncode is None:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            raise
        finally:
            signal.alarm(0)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, command)
    # Darwin reports bytes. Linux reports KiB when exercising the harness there.
    peak = usage.ru_maxrss * (1024 if sys.platform == "linux" else 1)
    return {"ms": elapsed, "cpu_ms": (usage.ru_utime + usage.ru_stime) * 1000,
            "peak_working_set_bytes": peak}


class Engine:
    def __init__(self, binary, directory, baseline):
        self.exe = binary.resolve(strict=True)
        self.baseline = baseline
        self.cwd = directory / "工作目录"
        self.cwd.mkdir(parents=True)
        home = directory / "测试用户"
        profile = home / "配置 profile"
        profile.mkdir(parents=True)
        self.env = dict(os.environ, HOME=str(home), TMPDIR=str(self.cwd),
                        XDG_CONFIG_HOME=str(home / ".config"), FLASHLINK_ENGINE_STATE_DIR=str(profile))
        self.auth = profile / "auth.json"
        self.log = profile / "host.log"
        self.config = profile / "host.conf"
        apps = profile / "apps.json"
        apps.write_text('{"env":{},"apps":[{"name":"Desktop"}]}', encoding="utf-8")
        self.config.write_text(f"file_apps = {apps}\nlog_path = {self.log}\ncredentials_file = {self.auth}\n",
                               encoding="utf-8")

    def run(self, mode):
        self.log.unlink(missing_ok=True)
        command = [self.exe, self.config, f"--{mode}"]
        if mode == "creds":
            self.auth.write_text('{"keep":"yes"}', encoding="utf-8")
            command += ["bench", "test-only"]
        sample = measure(command, self.cwd, self.env)
        log = self.log.read_text(encoding="utf-8")
        if "FlashLink Stream Engine " not in log and not (self.baseline and "Sunshine version: " in log):
            raise RuntimeError(f"Unexpected engine identity for {self.exe}")
        if mode == "creds":
            auth = json.loads(self.auth.read_text(encoding="utf-8"))
            digest = hashlib.sha256(("test-only" + auth["salt"]).encode()).digest()
            if (auth.get("keep") != "yes" or auth["username"] != "bench"
                    or auth["password"] != digest[::-1].hex().upper()):
                raise RuntimeError(f"Invalid --creds result for {self.exe}")
        return sample


def summarize(rows):
    result = {"runs": len(rows)}
    for metric in rows[0]:
        values = sorted(row[metric] for row in rows)
        result[f"median_{metric}"] = round(median(values), 3)
        result[f"p95_{metric}"] = round(values[math.ceil(0.95 * len(values)) - 1], 3)
    result["max_peak_working_set_bytes"] = max(row["peak_working_set_bytes"] for row in rows)
    return result


def timeout(signum, frame):
    raise TimeoutError("Engine command exceeded 20 seconds")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--runs", default=20, type=int)
    args = parser.parse_args()
    if sys.platform not in ("darwin", "linux") or sys.version_info < (3, 9):
        parser.error("Run on macOS or Linux with Python 3.9+")
    if args.runs < 1:
        parser.error("--runs must be positive")
    signal.signal(signal.SIGALRM, timeout)
    # Config parsing treats '#' and '=' specially. Avoid inheriting such a TMPDIR.
    with tempfile.TemporaryDirectory(prefix="flashlink-bench-", dir="/tmp") as root:
        engines = {name: Engine(path, Path(root) / name, name == "baseline")
                   for name, path in (("baseline", args.baseline), ("candidate", args.candidate)) if path}
        data = {}
        for name, engine in engines.items():
            first = {key: round(value, 3) for key, value in engine.run("version").items()}
            data[name] = {"bytes": engine.exe.stat().st_size, "first_version": first}
        for mode in ("version", "creds"):
            samples = {name: [] for name in engines}
            # Warm each executable twice. Alternate A/B order to reduce cache bias.
            for i in range(args.runs + 2):
                for name in (engines if i % 2 == 0 else reversed(engines)):
                    sample = engines[name].run(mode)
                    if i >= 2:
                        samples[name].append(sample)
            for name, rows in samples.items():
                data[name][mode] = summarize(rows)
        # Read the full images only after the timed runs to avoid warming the file cache.
        for name, engine in engines.items():
            digest = hashlib.sha256()
            with engine.exe.open("rb") as image:
                for chunk in iter(lambda: image.read(1024 * 1024), b""):
                    digest.update(chunk)
            data[name]["sha256"] = digest.hexdigest()
        print(json.dumps(data, indent=2))


if __name__ == "__main__":
    main()
