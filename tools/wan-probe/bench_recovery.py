# SPDX-License-Identifier: GPL-3.0-only
"""Alternate two QUIC builds across a bandwidth dip and two fixed-rate controls."""
import argparse
import csv
import json
from pathlib import Path
import subprocess


def collect(exe, scenario, seed):
    duration = 12 if scenario == "dynamic" else 5
    args = [str(exe), "--target", "wan-tunnel", "--seed", str(seed),
            "--packet-bytes", "1152", "--video-mbps", "40.93", "--frame-deadline-ms", "50",
            "--seconds", str(duration), "--burst-factor", "1" if scenario == "steady" else "3",
            "--bandwidth-kbps", "50000", "--one-way-ms", "12", "--jitter-ms", "2", "--loss-pct", "0.5"]
    if scenario == "dynamic":
        args += ["--dip-kbps", "28000"]
    result = json.loads(subprocess.check_output(args, timeout=duration + 30))
    if (result["target"] != "wan-tunnel" or result["congestion_control"] != "bbr"
            or result["seed"] != seed or result["video_sent_packets"] != 4440 * duration
            or result["video_expected_frames"] != 60 * duration):
        raise ValueError("Unexpected offered load")
    if scenario != "dynamic":
        for route in ("control", "audio"):
            result[route] = {"sent": result[route + "_sent"], "received": result[route + "_received"],
                             "p95_ms": result[route + "_rtt_p95_ms"]}
        return {"all": result}
    phases = result["recovery"]
    full = [phases[key] for key in ("before", "dip", "after")]
    if ([p["bandwidth_kbps"] for p in full] != [50000, 28000, 50000]
            or [p["start_secs"] for p in full] != [0, 4, 8]
            or phases["first_second_after"]["start_secs"] != 8
            or phases["first_second_after"]["duration_secs"] != 1):
        raise ValueError("Unexpected bandwidth sequence")
    for key in ("video_expected_packets", "video_received_packets", "video_ontime_packets",
                "video_expected_frames", "video_complete_frames", "video_ontime_frames"):
        if sum(p[key] for p in full) != result[key]:
            raise ValueError("Inconsistent video totals")
    for route in ("control", "audio"):
        for key in ("sent", "received"):
            if sum(p[route][key] for p in full) != result[route + "_" + key]:
                raise ValueError("Inconsistent probe totals")
    return phases


def trials(baseline, candidate, rounds, extra):
    scenarios = ("dynamic", "steady", "burst")
    builds = [("baseline", baseline), ("candidate", candidate)]
    for i in range(rounds):
        for j, scenario in enumerate(scenarios):
            for build, exe in (builds if (i + j) % 2 == 0 else reversed(builds)):
                yield i, scenario, build, exe
    if extra:
        for scenario in scenarios:
            for i in range(rounds):
                yield i, scenario, "extra", extra


def compare(baseline, candidate, output, rounds, extra=None):
    writer = None
    for i, scenario, build, exe in trials(baseline, candidate, rounds, extra):
        print(i + 1, scenario, build, flush=True)
        for name, phase in collect(exe, scenario, 701 + i).items():
            row = {"round": i + 1, "scenario": scenario, "build": build, "seed": 701 + i,
                   "phase": name, "start_secs": phase.get("start_secs", 0)}
            for key in ("duration_secs", "bandwidth_kbps", "video_expected_packets",
                        "video_received_packets", "video_ontime_packets", "video_packet_p95_ms",
                        "video_expected_frames", "video_complete_frames", "video_ontime_frames"):
                row[key] = phase[key]
            for route in ("control", "audio"):
                for key in ("sent", "received", "p95_ms"):
                    row[route + "_" + key] = phase[route][key]
            if writer is None:
                writer = csv.DictWriter(output, fieldnames=row, lineterminator="\n")
                writer.writeheader()
            writer.writerow(row)
            output.flush()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "output"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--extra", type=Path, help="Optional follow-up build after the interleaved trials")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("Use positive rounds")
    base = args.baseline.resolve(strict=True)
    candidate = args.candidate.resolve(strict=True)
    extra = args.extra.resolve(strict=True) if args.extra else None
    with args.output.open("x", encoding="utf-8", newline="") as stream:
        compare(base, candidate, stream, args.rounds, extra)
