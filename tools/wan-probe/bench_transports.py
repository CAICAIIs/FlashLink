# SPDX-License-Identifier: GPL-3.0-only
"""Compare local Release bridges. Store one row per run in execution order."""

import argparse
import csv
import json
import math
from pathlib import Path
from statistics import median
import subprocess


NETWORK_FLAGS = ("--one-way-ms", "--jitter-ms", "--loss-pct", "--bandwidth-kbps")
PROFILES = {
    "local": (0, 0, 0, 0),
    "delay": (15, 0, 0, 0),
    "loss": (15, 2, 1, 0),
    "limited": (15, 2, 1, 10000),
}
ROUNDS = 4
# Run the fixed-delay sensitivity check after the original three conditions.
SERIES = (("local", "loss", "limited"), ("delay",))
ICE_SERIES = (("local", "delay", "loss", "limited"),)
ICE_SETUP = ["ice_setup_ms", "quic_setup_ms"]
ICE_FIELDS = ["ice_tx_packets", "ice_rx_packets", *ICE_SETUP]
METRICS = [
    "control_rtt_p50_ms", "control_rtt_p95_ms", "control_delivery_pct",
    "audio_delivery_pct", "video_delivery_pct", "video_goodput_mbps", "video_max_gap_ms",
]


def runs(ice, rounds, headroom=False):
    series = ICE_SERIES if ice else SERIES
    if headroom:
        series = (("limited",),)
    for profiles in series:
        for number in range(1, rounds + 1):
            for profile in profiles:
                # The signed direct mode pins the host endpoint. Its unpaired
                # benchmark counterpart can use the UDP impairment proxy.
                direct = "paired-quic" if profile == "local" else "wan-tunnel"
                targets = ["legacy-bridge", direct]
                if ice:
                    targets.insert(1, "ice-quic")
                # Each implementation occupies each position once per cycle.
                offset = (number - 1) % len(targets)
                for target in targets[offset:] + targets[:offset]:
                    yield number, profile, target


def validate(row, headroom=False):
    # Check both the live report and the saved CSV. A target label alone
    # cannot establish that traffic actually used the nominated ICE path.
    if row["target"] == "ice-quic":
        if (any(not row.get(k) or int(row[k]) <= 0 for k in ("ice_tx_packets", "ice_rx_packets"))
                or any(row.get(k) in ("", None) or not 0 <= float(row[k]) < math.inf for k in ICE_SETUP)
                or int(row["quic_pmtu"]) != 1200
                or int(row["quic_max_udp_payload_bytes"]) < int(row["video_packet_bytes"])):
            raise ValueError("Missing ICE traffic, setup timing or QUIC datagram budget")
    elif any(row.get(k) not in (None, "") for k in ICE_FIELDS):
        raise ValueError("Unexpected ICE telemetry on comparison target")
    network = (int(row["one_way_delay_ms"]), int(row["jitter_ms"]),
               float(row["loss_pct"]), int(row["bandwidth_kbps"] or 0))
    if network != PROFILES[row["profile"]]:
        raise ValueError("Unexpected network conditions")
    # 6 seconds at 60 frames/s, integer frame bursts and 50 Hz probes per route.
    rate, packets = (8, 15 * 360) if headroom else (25, 47 * 360)
    if (int(row["duration_secs"]) != 6 or float(row["target_video_mbps"]) != rate
            or int(row["video_packet_bytes"]) != 1120
            or not int(row["video_sent_packets"]) == int(row["video_expected_packets"]) == packets
            or not int(row["control_sent"]) == int(row["audio_sent"]) == 300):
        raise ValueError("Incomplete or unexpected workload")
    for stream in ("control", "audio", "video"):
        suffix = "_packets" if stream == "video" else ""
        sent = int(row[f"{stream}_sent{suffix}"])
        received = int(row[f"{stream}_received{suffix}"])
        if not 0 <= received <= sent or not math.isclose(
                float(row[f"{stream}_delivery_pct"]), 100 * received / sent):
            raise ValueError(f"Inconsistent {stream} delivery counts")
    delay, jitter = network[:2]
    min_rtt = 2 * (delay - jitter)
    p50 = row["control_rtt_p50_ms"]
    p95 = row["control_rtt_p95_ms"]
    if int(row["control_received"]) == 0:
        if p50 not in ("", None) or p95 not in ("", None):
            raise ValueError("Unexpected RTT without control echoes")
    elif (p50 in ("", None) or p95 in ("", None)
          or not min_rtt <= float(p50) <= float(p95) < math.inf):
        raise ValueError("Invalid control RTT or below the proxy minimum")


def measure(bench, bridge, output, ice, rounds, headroom=False):
    writer = None
    for number, profile, target in runs(ice, rounds, headroom):
        print(f"{number}/{rounds} {profile} {target}", flush=True)
        command = [
            str(bench.resolve(strict=True)), "--target", target,
            "--bridge-bin", str(bridge.resolve(strict=True)), "--seconds", "6",
            "--video-mbps", "8" if headroom else "25", "--packet-bytes", "1120",
        ]
        for flag, value in zip(NETWORK_FLAGS, PROFILES[profile]):
            if value:
                command.extend([flag, str(value)])
        report = json.loads(subprocess.check_output(command))
        if report["target"] != target:
            raise ValueError("Unexpected benchmark target")
        video = report.pop("host_video") or {}
        extra = {k: report.pop(k, None) for k in ICE_FIELDS}
        row = {"round": number, "profile": profile, **report}
        for key in ("sent_packets", "dropped_queue_full", "dropped_congestion",
                    "dropped_expired", "dropped_oversize"):
            row[f"host_video_{key}"] = video.get(key)
        if ice:
            row.update(rounds=rounds, **extra)
        validate(row, headroom)
        if writer is None:
            writer = csv.DictWriter(output, fieldnames=row.keys(), lineterminator="\n")
            writer.writeheader()
        writer.writerow(row)
        output.flush()


def summarize(path, require_ice=False, expected_rounds=None, headroom=False):
    with path.open(encoding="utf-8", newline="") as source:
        rows = list(csv.DictReader(source))
    ice = bool(rows and "rounds" in rows[0])
    rounds = int(rows[0]["rounds"]) if ice else ROUNDS
    if ((require_ice and not ice) or (expected_rounds is not None and expected_rounds != rounds)
            or len(rows) != rounds * (1 if headroom else len(PROFILES)) * (3 if ice else 2)
            or (ice and any(int(r["rounds"]) != rounds for r in rows))
            or [(int(r["round"]), r["profile"], r["target"]) for r in rows] != list(runs(ice, rounds, headroom))):
        raise ValueError("Incomplete or reordered matrix")
    metrics = METRICS + ICE_SETUP if ice else METRICS
    groups = {}
    for row in rows:
        validate(row, headroom)
        groups.setdefault((row["profile"], row["target"]), []).append(row)
    print("profile", "target", "control_received/sent", *metrics, sep="\t")
    for key, group in groups.items():
        values = []
        for metric in metrics:
            # All rounds offer the same number of probes and video packets.
            if metric.endswith("_delivery_pct"):
                values.append(f"{sum(float(r[metric]) for r in group) / rounds:.3f}")
                continue
            # Never silently discard a run with zero control echoes.
            samples = [float(r[metric]) for r in group if r[metric]]
            values.append(f"{median(samples):.3f}" if len(samples) == rounds else "n/a")
        received = sum(int(r["control_received"]) for r in group)
        sent = sum(int(r["control_sent"]) for r in group)
        print(*key, f"{received}/{sent}", *values, sep="\t")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", type=Path)
    parser.add_argument("--bench", type=Path)
    parser.add_argument("--bridge", type=Path)
    parser.add_argument("--ice", action="store_true", help="compare the nominated ICE path with both baselines")
    parser.add_argument("--headroom", action="store_true", help="only the 10 Mbps profile with 8 Mbps offered video")
    parser.add_argument("--rounds", type=int, help="rounds per profile with --ice (default 3)")
    args = parser.parse_args()
    if args.rounds is not None and (not args.ice or args.rounds < 1):
        parser.error("--rounds requires --ice and a positive count")
    if args.bench and args.bridge:
        with args.csv.open("x", encoding="utf-8", newline="") as output:
            measure(args.bench, args.bridge, output, args.ice, args.rounds or (3 if args.ice else ROUNDS), args.headroom)
    elif args.bench or args.bridge:
        parser.error("Specify both --bench and --bridge to collect data, or neither to summarize")
    summarize(args.csv, args.ice, args.rounds, args.headroom)
