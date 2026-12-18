# SPDX-License-Identifier: GPL-3.0-only
"""Compare local Release bridges. Store one row per run in execution order."""

import argparse
import csv
import json
from pathlib import Path
from statistics import median
import subprocess


IMPAIRMENT = ["--one-way-ms", "15", "--jitter-ms", "2", "--loss-pct", "1"]
PROFILES = {
    "local": [],
    "loss": IMPAIRMENT,
    "limited": IMPAIRMENT + ["--bandwidth-kbps", "10000"],
    "delay": ["--one-way-ms", "15"],
}
ROUNDS = 4
# Run the fixed-delay sensitivity check after the original three conditions.
SERIES = (("local", "loss", "limited"), ("delay",))
METRICS = [
    "control_rtt_p50_ms", "control_rtt_p95_ms", "control_delivery_pct",
    "audio_delivery_pct", "video_delivery_pct", "video_goodput_mbps", "video_max_gap_ms",
]


def runs(profiles):
    for number in range(1, ROUNDS + 1):
        for profile in profiles:
            # A UDP proxy changes the endpoint signed by the paired host.
            targets = ["legacy-bridge", "wan-tunnel" if PROFILES[profile] else "paired-quic"]
            if number % 2 == 0:
                targets.reverse()
            for target in targets:
                yield number, profile, target


def measure(bench, bridge, output, profiles):
    writer = None
    for number, profile, target in runs(profiles):
        print(f"{number}/{ROUNDS} {profile} {target}", flush=True)
        command = [
            str(bench.resolve(strict=True)), "--target", target,
            "--bridge-bin", str(bridge.resolve(strict=True)), "--seconds", "6",
            "--video-mbps", "25", "--packet-bytes", "1120", *PROFILES[profile],
        ]
        report = json.loads(subprocess.check_output(command))
        if (report["target"] != target
                or report["video_sent_packets"] != report["video_expected_packets"]):
            raise RuntimeError("Unexpected target or incomplete video source")
        rtt = report["control_rtt_p50_ms"]
        min_rtt = 2 * (report["one_way_delay_ms"] - report["jitter_ms"])
        if rtt is not None and rtt < min_rtt:
            raise RuntimeError("Control RTT below the proxy minimum")
        video = report.pop("host_video") or {}
        row = {"round": number, "profile": profile, **report}
        for key in ("sent_packets", "dropped_queue_full", "dropped_congestion",
                    "dropped_expired", "dropped_oversize"):
            row[f"host_video_{key}"] = video.get(key)
        if writer is None:
            writer = csv.DictWriter(output, fieldnames=row.keys(), lineterminator="\n")
            if not output.tell():
                writer.writeheader()
        writer.writerow(row)
        output.flush()


def summarize(path):
    with path.open(encoding="utf-8", newline="") as source:
        rows = list(csv.DictReader(source))
    if [(int(r["round"]), r["profile"], r["target"]) for r in rows] != [
        run for profiles in SERIES for run in runs(profiles)
    ]:
        raise ValueError("Incomplete or reordered matrix")
    print("profile", "target", "control_received/sent", *METRICS, sep="\t")
    groups = {}
    for row in rows:
        groups.setdefault((row["profile"], row["target"]), []).append(row)
    for key, group in groups.items():
        values = []
        for metric in METRICS:
            # All rounds offer the same number of probes and video packets.
            if metric.endswith("_delivery_pct"):
                values.append(f"{sum(float(r[metric]) for r in group) / ROUNDS:.3f}")
                continue
            # Never silently discard a run with zero control echoes.
            samples = [float(r[metric]) for r in group if r[metric]]
            values.append(f"{median(samples):.3f}" if len(samples) == ROUNDS else "n/a")
        received = sum(int(r["control_received"]) for r in group)
        sent = sum(int(r["control_sent"]) for r in group)
        print(*key, f"{received}/{sent}", *values, sep="\t")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", type=Path)
    parser.add_argument("--bench", type=Path)
    parser.add_argument("--bridge", type=Path)
    args = parser.parse_args()
    if args.bench and args.bridge:
        with args.csv.open("x", encoding="utf-8", newline="") as output:
            for profiles in SERIES:
                measure(args.bench, args.bridge, output, profiles)
    elif args.bench or args.bridge:
        parser.error("Specify both --bench and --bridge to collect data, or neither to summarize")
    summarize(args.csv)
