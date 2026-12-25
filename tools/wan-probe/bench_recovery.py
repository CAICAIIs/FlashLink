# SPDX-License-Identifier: GPL-3.0-only
"""Compare QUIC builds across bandwidth dips. Add --bridge-bin for the 1%-2% loss matrix."""
import argparse
import csv
import json
from pathlib import Path
import subprocess


QUALITY = {"dip1": (9, 1), "dip2": (9, 2), "flat1": (5, 1)}
DIPS = {"dynamic", "dip1", "dip2"}


def collect(exe, scenario, seed, bridge=None):
    duration, loss = QUALITY.get(scenario, (12 if scenario == "dynamic" else 5, 0.5))
    target = "legacy-bridge" if bridge else "wan-tunnel"
    delay = 15 if scenario in QUALITY else 12
    burst = 1 if scenario == "steady" else 3
    args = [str(exe), "--target", target, "--seed", str(seed),
            "--packet-bytes", "1152", "--video-mbps", "40.93", "--frame-deadline-ms", "50",
            "--seconds", str(duration), "--burst-factor", str(burst),
            "--bandwidth-kbps", "50000", "--one-way-ms", str(delay),
            "--jitter-ms", "2", "--loss-pct", str(loss)]
    if bridge:
        args += ["--bridge-bin", str(bridge)]
    if scenario in QUALITY:
        args += ["--probe-diagnostics"]
    if scenario in DIPS:
        args += ["--dip-kbps", "28000"]
    result = json.loads(subprocess.check_output(args, timeout=duration + 30))
    if (result["target"] != target or result["congestion_control"] != ("usrsctp-rfc2581" if bridge else "bbr")
            or result["duration_secs"] != duration or result["burst_factor"] != burst
            or result["one_way_delay_ms"] != delay or result["jitter_ms"] != 2
            or result["frame_deadline_ms"] != 50 or result["video_packet_bytes"] != 1152
            or result["loss_pct"] != loss or result["bandwidth_kbps"] != 50000
            or result["seed"] != seed or result["video_sent_packets"] != 4440 * duration
            or result["video_expected_frames"] != 60 * duration):
        raise ValueError("Unexpected offered load")
    if scenario not in DIPS:
        for route in ("control", "audio"):
            result[route] = {"sent": result[route + "_sent"], "received": result[route + "_received"],
                             "p95_ms": result[route + "_rtt_p95_ms"]}
        if scenario in QUALITY:
            attach_diagnostics(result, result)
        return {"all": result}
    phases = result["recovery"]
    full = [phases[key] for key in ("before", "dip", "after")]
    third = duration // 3
    if ([p["bandwidth_kbps"] for p in full] != [50000, 28000, 50000]
            or [p["start_secs"] for p in full] != [0, third, 2 * third]
            or phases["first_second_after"]["start_secs"] != 2 * third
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
    if scenario in QUALITY:
        for phase in phases.values():
            attach_diagnostics(phase, result)
    return phases


def attach_diagnostics(phase, result):
    for route in ("control", "audio"):
        probes = phase[route]
        if not (0 <= probes["received"] <= probes["sent"] == phase["duration_secs"] * 50):
            raise ValueError("Inconsistent probe count")
        probes["run_max_send_lag_us"] = result["probe_diagnostics"][route]["max_send_lag_us"]
        if "recovery" in result:
            deadlines = probes["deadlines"]
            timely = deadlines["replies_within_100ms"]
            longest = deadlines["longest_miss_run"]
            if not (0 <= timely <= probes["received"] and 0 <= longest <= probes["sent"] - timely):
                raise ValueError("Inconsistent probe deadlines")
            probes.update(deadlines)


def trials(baseline, candidate, rounds, extra, bridge=None):
    scenarios = QUALITY if bridge else ("dynamic", "steady", "burst")
    if bridge:
        # Collect the compatibility control first. Alternate QUIC builds to
        # reduce fixed ordering effects when comparing their video pacers.
        for i in range(rounds):
            for scenario in scenarios:
                yield i, scenario, "bridge", baseline
    builds = [("baseline", baseline), ("candidate", candidate)]
    for i in range(rounds):
        for j, scenario in enumerate(scenarios):
            for build, exe in (builds if (i + j) % 2 == 0 else reversed(builds)):
                yield i, scenario, build, exe
    if extra:
        for scenario in scenarios:
            for i in range(rounds):
                yield i, scenario, "extra", extra


def compare(baseline, candidate, output, rounds, extra=None, bridge=None):
    writer = None
    for i, scenario, build, exe in trials(baseline, candidate, rounds, extra, bridge):
        print(i + 1, scenario, build, flush=True)
        seed = (901 if bridge else 701) + i
        phases = collect(exe, scenario, seed, bridge if build == "bridge" else None)
        for name, phase in phases.items():
            row = {"round": i + 1, "scenario": scenario, "build": build, "seed": seed,
                   "phase": name, "start_secs": phase.get("start_secs", 0)}
            if bridge:
                row["loss_pct"] = QUALITY[scenario][1]
            for key in ("duration_secs", "bandwidth_kbps", "video_expected_packets",
                        "video_received_packets", "video_ontime_packets", "video_packet_p95_ms",
                        "video_expected_frames", "video_complete_frames", "video_ontime_frames"):
                row[key] = phase[key]
            for route in ("control", "audio"):
                for key in ("sent", "received", "p95_ms"):
                    row[route + "_" + key] = phase[route][key]
                if bridge:
                    for key in ("replies_within_100ms", "longest_miss_run", "run_max_send_lag_us"):
                        row[route + "_" + key] = phase[route].get(key)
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
    parser.add_argument("--bridge-bin", type=Path, help="Compare with wan_bridge at 1%-2% loss and 15±2 ms one way")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("Use positive rounds")
    base = args.baseline.resolve(strict=True)
    candidate = args.candidate.resolve(strict=True)
    extra = args.extra.resolve(strict=True) if args.extra else None
    bridge = args.bridge_bin.resolve(strict=True) if args.bridge_bin else None
    with args.output.open("x", encoding="utf-8", newline="") as stream:
        compare(base, candidate, stream, args.rounds, extra, bridge)
