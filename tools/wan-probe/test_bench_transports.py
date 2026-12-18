# SPDX-License-Identifier: GPL-3.0-only
"""Exercise matrix collection and replay without opening sockets."""
import contextlib
import csv
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import bench_transports as bench


def report(command):
    opts = dict(zip(command[1::2], command[2::2]))
    result = dict(
        target=opts["--target"], duration_secs=opts["--seconds"], target_video_mbps=opts["--video-mbps"],
        video_packet_bytes=opts["--packet-bytes"], video_sent_packets=16920, video_expected_packets=16920,
        one_way_delay_ms=opts.get("--one-way-ms", 0), jitter_ms=opts.get("--jitter-ms", 0),
        loss_pct=opts.get("--loss-pct", 0), bandwidth_kbps=opts.get("--bandwidth-kbps"),
        control_sent=300, control_received=300, audio_sent=300, audio_received=300,
        video_received_packets=16920, host_video=None,
        quic_pmtu=None, quic_max_udp_payload_bytes=None,
        control_rtt_p50_ms=31, control_rtt_p95_ms=32, video_goodput_mbps=25, video_max_gap_ms=18,
        video_delivery_pct=100, control_delivery_pct=100, audio_delivery_pct=100,
    )
    if result["target"] == "ice-quic":
        result.update(ice_tx_packets=20100, ice_rx_packets=20000, ice_setup_ms=100, quic_setup_ms=50,
                      quic_pmtu=1200, quic_max_udp_payload_bytes=1161)
    if opts["--video-mbps"] == "8":
        result.update(video_sent_packets=5400, video_expected_packets=5400, video_received_packets=5400)
    return json.dumps(result)


class TransportMatrixTest(unittest.TestCase):
    def collect(self, ice, rounds, headroom=False):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name, "runs.csv")
        with path.open("x", encoding="utf-8", newline="") as output, \
                patch.object(bench.subprocess, "check_output", report), contextlib.redirect_stdout(io.StringIO()):
            bench.measure(Path(__file__), Path(__file__), output, ice, rounds, headroom)
        return path

    def test_headroom_reuses_only_the_capped_link(self):
        path = self.collect(True, 3, True)
        with contextlib.redirect_stdout(io.StringIO()):
            bench.summarize(path, require_ice=True, headroom=True)
        with self.assertRaises(ValueError):
            bench.summarize(path)
        with path.open(encoding="utf-8", newline="") as source:
            rows = list(csv.DictReader(source))
        self.assertEqual(len(rows), 9)
        self.assertTrue(all(r["profile"] == "limited" and r["target_video_mbps"] == "8" for r in rows))

    def test_legacy_order_and_schema(self):
        path = self.collect(False, 4)
        with path.open(encoding="utf-8", newline="") as source:
            rows = list(csv.DictReader(source))
        self.assertEqual(len(rows), 32)
        self.assertNotIn("ice_setup_ms", rows[0])
        self.assertEqual(rows[6]["target"], "paired-quic")
        self.assertEqual(rows[24]["profile"], "delay")
        with contextlib.redirect_stdout(io.StringIO()):
            bench.summarize(path)
        with self.assertRaises(ValueError):
            bench.summarize(path, require_ice=True)

    def test_rotation_and_truncated_final_round(self):
        path = self.collect(True, 3)
        with path.open(encoding="utf-8", newline="") as source:
            rows = list(csv.DictReader(source))
        self.assertEqual(len(rows), 36)
        for profile in bench.PROFILES:
            targets = [r["target"] for r in rows if r["profile"] == profile]
            for i in range(3):
                self.assertEqual(len(set(targets[i::3])), 3)
        with contextlib.redirect_stdout(io.StringIO()) as summary:
            bench.summarize(path)
        self.assertIn("ice-quic\t900/900", summary.getvalue())
        self.assertIn("\t100.000\t50.000\n", summary.getvalue())
        lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
        path.write_text("".join(lines[:-12]), encoding="utf-8")
        with self.assertRaises(ValueError):
            bench.summarize(path)

    def test_reject_unsubstantiated_ice_or_proxy_bypass(self):
        with self.collect(True, 1).open(encoding="utf-8", newline="") as source:
            row = next(r for r in csv.DictReader(source) if r["profile"] == "loss" and r["target"] == "ice-quic")
        for key, bad in [("ice_tx_packets", ""), ("ice_rx_packets", "0"), ("ice_setup_ms", "nan"),
                         ("quic_setup_ms", ""), ("quic_pmtu", "1452"), ("quic_max_udp_payload_bytes", "1119"),
                         ("control_rtt_p50_ms", "2"), ("one_way_delay_ms", "0"), ("video_sent_packets", "1"),
                         ("audio_received", "301"), ("control_received", "0"), ("video_delivery_pct", "99"),
                         ("control_rtt_p95_ms", "nan")]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                bench.validate({**row, key: bad})


if __name__ == "__main__":
    unittest.main()
