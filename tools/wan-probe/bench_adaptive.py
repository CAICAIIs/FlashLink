# SPDX-License-Identifier: GPL-3.0-only
"""Replay identical *offered* frame loads through the bridge and two QUIC builds."""

import argparse
import csv
import json
from pathlib import Path
import subprocess

# one-way delay (ms), jitter (ms), loss (%), link (kbps), first frame multiplier
PROFILES = {
    "local": (0, 0, 0, 0, 3),
    "steady": (12, 2, 0.5, 50000, 1),
    "burst": (12, 2, 0.5, 50000, 3),
    "overload": (15, 2, 1, 28000, 3),
}
VIDEO = ("dropped_queue_full", "dropped_expired", "dropped_congestion",
         "dropped_oversize", "peak_queued_packets", "max_queue_wait_us")


def compare(baseline, candidate, bridge, output, rounds, seconds):
    writer = None
    for i in range(rounds):
        for profile, (delay, jitter, loss, limit, burst) in PROFILES.items():
            target = "paired-quic" if profile == "local" else "wan-tunnel"
            builds = [("baseline", baseline, target), ("candidate", candidate, target),
                      ("bridge", candidate, "legacy-bridge")]
            offset = i % len(builds)
            for build, exe, mode in builds[offset:] + builds[:offset]:
                print(i + 1, profile, build, flush=True)
                command = [str(exe), "--target", mode, "--bridge-bin", str(bridge),
                           "--seconds", str(seconds), "--packet-bytes", "1152",
                           "--video-mbps", "40.93", "--burst-factor", str(burst),
                           "--frame-deadline-ms", "50", "--seed", str(120 + i)]
                if limit:
                    command.extend(["--one-way-ms", str(delay), "--jitter-ms", str(jitter),
                                    "--loss-pct", str(loss), "--bandwidth-kbps", str(limit)])
                result = json.loads(subprocess.check_output(command, timeout=seconds + 60))
                expected = 60 * seconds
                if (result["target"] != mode or result["seed"] != 120 + i
                        or result["burst_factor"] != burst or result["video_expected_frames"] != expected
                        or result["video_expected_packets"] != 74 * expected
                        or not 0 <= result["video_ontime_frames"] <= result["video_complete_frames"] <= expected
                        or not 0 <= result["video_ontime_packets"] <= result["video_received_packets"]
                        <= result["video_sent_packets"] <= 74 * expected):
                    raise ValueError("Inconsistent benchmark result")
                video = result.pop("host_video")
                if (video is None) != (build == "bridge"):
                    raise ValueError("Unexpected transport counters")
                row = {"round": i + 1, "profile": profile, "build": build, **result}
                row.update({"host_video_" + key: (video or {}).get(key) for key in VIDEO})
                if writer is None:
                    writer = csv.DictWriter(output, fieldnames=row, lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)
                output.flush()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "bridge", "output"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=5)
    args = parser.parse_args()
    if args.rounds < 1 or args.seconds < 1:
        parser.error("Use positive rounds and seconds")
    with args.output.open("x", encoding="utf-8", newline="") as stream:
        compare(args.baseline.resolve(strict=True), args.candidate.resolve(strict=True),
                args.bridge.resolve(strict=True), stream, args.rounds, args.seconds)
