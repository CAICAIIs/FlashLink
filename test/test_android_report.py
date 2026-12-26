"""Offline logcat fixtures. These tests must never select a real device."""
import json
import subprocess
import unittest
from unittest.mock import patch

from test_flashlink import android_report, android_samples


VIDEO = "VIDEO width=1280 height=720 window_ms=1000 received=59 rendered=58 lost=1 decode_ms_total=110"
RATE = "STREAM_BITRATE video_rx_kbps=14567 auto=true ceiling=40000 confirmed=40000 recommended=24000 pending=24000"


def log(*items):
    for i, item in enumerate(items):
        level = "D" if item.startswith(("STREAM_RTT", "STREAM_BITRATE")) else "I"
        yield f"{1700000000 + i}.123456  858  902 {level} FlashLinkSession: {item}"


class AndroidReportTest(unittest.TestCase):
    def test_attempts_keep_the_degradation_and_recovered_route(self):
        result = android_samples(log(
            "PLAYBACK_ATTEMPT attempt=1 recovery=false", "PLAYBACK_PATH path=ice_direct transport=quic-v2",
            "PLAYBACK_PRESENTED attempt=1 after_ms=37", "STREAM_STARTED", VIDEO, RATE,
            "AUTO_BITRATE_RESULT APPLIED kbps=24000", "STREAM_RTT ms=41 poor=true audio_underruns=3",
            "PLAYBACK_LOSS attempt=1 reason=direct_degraded", "RETRY_ATTEMPT",
            "PLAYBACK_ATTEMPT attempt=2 recovery=true", "PLAYBACK_PATH path=personal_turn transport=bridge-v1",
            "STREAM_RESUMED", "STREAM_PATH bridge", "PLAYBACK_PRESENTED attempt=2 after_ms=98",
            "PLAYBACK_PRESENTED attempt=1 after_ms=123", "PLAYBACK_LOSS attempt=1 reason=network",
            "STREAM_RTT ms=32 poor=false audio_underruns=9", VIDEO, "MANUAL_EXIT"))
        playback = result["playback"]
        first, second = playback["attempts"]
        self.assertEqual((first["player_first_frame_ms"], first["reason"], first["lost"]), (37, "direct_degraded", 1))
        self.assertEqual((second["player_first_frame_ms"], second["path"]), (98, "personal_turn"))
        self.assertNotIn("reason", second)
        self.assertIsNone(second["audio_underruns_delta"])
        self.assertEqual(playback["signals"][0]["pending_kbps"], 24000)
        self.assertEqual(playback["signals"][-1]["attempt_no"], 2)
        self.assertEqual([e["kbps"] for e in playback["changes"] if "kbps" in e], [24000])
        self.assertEqual(result["video"]["1280x720"]["mean_surface_fps"], 58)
        self.assertEqual([w["attempt_no"] for w in result["recent_video_windows"]], [1, 2])

    def test_new_launch_discards_old_attempts_even_before_connection(self):
        result = android_samples(log("PLAYBACK_ATTEMPT attempt=1 recovery=false", "STREAM_STARTED", VIDEO, RATE,
                                     "PLAYBACK_ATTEMPT attempt=1 recovery=false", "PLAYBACK_PATH path=ip transport=native"))
        self.assertEqual(result["events"], [])
        self.assertEqual(result["video"], {})
        self.assertEqual(result["playback"]["signals"], [])
        self.assertFalse(result["playback"]["attempts"][0]["connected"])

    def test_legacy_logs_reset_at_start_not_resume(self):
        result = android_samples(log("STREAM_STARTED", VIDEO, "STREAM_STARTED", "STREAM_PATH direct", VIDEO,
                                     "STREAM_INTERRUPTED", "STREAM_RESUMED", "STREAM_PATH personal_turn transport=quic-v2"))
        self.assertEqual(result["events"][0], {"after_s": 0.0, "event": "STREAM_STARTED"})
        self.assertEqual(result["video"]["1280x720"]["windows"], 1)
        first, second = result["playback"]["attempts"]
        self.assertEqual(first["transport"], "native")
        self.assertEqual(second["path"], "personal_turn")
        self.assertIsNone(second["player_first_frame_ms"])

    def test_unknown_path_can_be_filled_by_a_matching_player_sample(self):
        result = android_samples(log("PLAYBACK_ATTEMPT attempt=1 recovery=false",
                                     "PLAYBACK_PATH path=unknown transport=quic-v2", "STREAM_STARTED",
                                     "STREAM_PATH public_direct", "STREAM_PATH ice_direct transport=quic-v2"))
        attempt = result["playback"]["attempts"][0]
        self.assertEqual((attempt["path"], attempt["transport"]), ("ice_direct", "quic-v2"))

    def test_audio_baselines_ignore_counter_resets_and_missing_readings(self):
        playback = android_samples(log(*(f"STREAM_RTT ms=-1 poor=false audio_underruns={n}"
                                         for n in [20, 23, 0, 1, -1, 6, 8])))["playback"]
        self.assertEqual(playback["attempts"][0]["audio_underruns_delta"], 6)
        self.assertIsNone(playback["signals"][0]["rtt_ms"])
        self.assertIsNone(playback["signals"][4]["audio_underruns"])

    def test_unknown_sensitive_and_malformed_fields_are_not_exported(self):
        bad = list(log("PLAYBACK_PATH path=10.1.2.3 transport=native", "STREAM_PATH bridge secret",
                       "PLAYBACK_LOSS attempt=1 reason=secret", RATE + " code=12345678", "AUTO_BITRATE_RESULT secret kbps=1",
                       "VIDEO " + "9" * 5000)) + ["1234.00 1 2 I OtherTag: STREAM_STARTED"]
        self.assertEqual(android_samples(bad)["status"], "unavailable")
        self.assertEqual(json.dumps(android_samples(bad + list(log(RATE)))), json.dumps(android_samples(log(RATE))))

    def test_bounded_history_keeps_counts(self):
        result = android_samples(log(*([RATE, VIDEO, "AUTO_BITRATE_RESULT UNCONFIRMED kbps=0"] * 605)))
        p = result["playback"]
        self.assertEqual((len(p["signals"]), len(p["changes"]), len(result["recent_video_windows"])), (600, 64, 240))
        self.assertEqual(p["dropped"]["signals"], 5)
        self.assertEqual(p["attempts"][0]["bitrate_samples"], 605)
        self.assertEqual(result["video"]["1280x720"]["windows"], 605)

    def test_android_11_uid_format_survives_process_exit_and_rejects_other_apps(self):
        package = "io.github.ricardomin.flashlink"
        cmd = ("logcat", "-d", "-v", "epoch", "-v", "uid", "-s", "FlashLinkSession:D")
        output = {("get-state",): "device", ("shell", "dumpsys", "package", package): "userId=10130 versionCode=327",
                  ("shell", "am", "get-current-user"): "0", ("logcat", "--help"): "--pid=PID epoch uid usec",
                  cmd: "\n".join([
                      "  1798272879.788 10130  2480  2480 I FlashLinkSession: STREAM_STARTED",
                      "  1798272879.789 10130  2480  2480 D FlashLinkSession: " + RATE,
                      "  1798272879.790 10131  2540  2540 I FlashLinkSession: STREAM_STARTED",
                      "  1798272879.791 10130 2540 I FlashLinkSession: STREAM_STARTED",
                      "  1798272879.792 10130  2550  2550 I FlashLinkSession: STREAM_RESUMED"])}
        def fake(command, timeout):
            return subprocess.CompletedProcess(command, 0, output.get(tuple(command[1:]), ""))
        with patch("test_flashlink.execute", side_effect=fake):
            report = android_report("adb")
        self.assertEqual([a["bitrate_samples"] for a in report["playback"]["attempts"]], [1, 0])

    def test_adb_requests_debug_only_for_the_selected_package_and_tag(self):
        package = "io.github.ricardomin.flashlink"
        output = {("get-state",): "device", ("shell", "dumpsys", "package", package): "appId=10234 versionCode=330",
                  ("shell", "am", "get-current-user"): "10"}
        for options, pid, switch in [("--uid --pid", "", "--uid=1010234"), ("--pid", "231", "--pid=231"),
                                     ("--pid", "", None)]:
            output[("logcat", "--help")] = options
            output[("shell", "pidof", "-s", package)] = pid
            def fake(command, timeout):
                return subprocess.CompletedProcess(command, 0, output.get(tuple(command[1:]), ""))
            with patch("test_flashlink.execute", side_effect=fake) as runner:
                result = android_report("adb")
            reads = [args[0][0] for args in runner.call_args_list if "-d" in args[0][0]]
            if switch:
                self.assertEqual(reads, [["adb", "logcat", "-d", "-v", "epoch", switch, "-s", "FlashLinkSession:D"]])
            else:
                self.assertEqual(reads, [])
                self.assertEqual(result["reason"], "flashlink_logcat_scope_unavailable")


if __name__ == "__main__":
    unittest.main()
