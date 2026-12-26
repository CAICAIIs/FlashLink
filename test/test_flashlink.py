#!/usr/bin/env python3
"""Run FlashLink development checks or collect a local field report (Python 3.8+)."""
import argparse
from collections import Counter, deque
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "apps/flashlink"
HOST_APP = ROOT / "apps/flashlink_host"
EVENTS = {"STREAM_STARTED", "STREAM_INTERRUPTED", "RETRY_ATTEMPT", "STREAM_RESUMED",
          "RETRY_EXHAUSTED", "MANUAL_EXIT"}
VIDEO = re.compile(r"VIDEO width=(\d{1,5}) height=(\d{1,5}) window_ms=(\d{1,10}) received=(\d{1,10}) "
                   r"rendered=(\d{1,10}) lost=(\d{1,10}) decode_ms_total=(\d{1,10})")
LOGCAT = re.compile(r"\s*([0-9]{1,10}\.[0-9]{1,9})\s+\d+\s+\d+\s+[DI]\s+FlashLinkSession\s*:\s*(.{1,240})")
ATTEMPT = re.compile(r"PLAYBACK_ATTEMPT attempt=([1-9]\d{0,5}) recovery=(true|false)")
PLAYBACK_PATH = re.compile(r"PLAYBACK_PATH path=(lan|ip|public|direct_udp|ice_direct|ipv4|ipv6|personal_turn|unknown) "
                           r"transport=(native|bridge-v1|quic-v2|unknown)")
PRESENTED = re.compile(r"PLAYBACK_PRESENTED attempt=([1-9]\d{0,5}) after_ms=(\d{1,10})")
LOSS = re.compile(r"PLAYBACK_LOSS attempt=([1-9]\d{0,5}) reason=(direct_degraded|network)")
STREAM_PATH = re.compile(r"STREAM_PATH (?:(direct|public_direct|bridge)|"
                         r"(direct_udp|ice_direct|personal_turn) transport=quic-v2)")
RTT = re.compile(r"STREAM_RTT ms=(-1|\d{1,10}) poor=(true|false) audio_underruns=(-1|\d{1,10})")
BITRATE = re.compile(r"STREAM_BITRATE video_rx_kbps=(\d{1,10}) auto=(true|false) ceiling=(\d{1,6}) "
                     r"confirmed=(\d{1,6}) recommended=(\d{1,6}) pending=(\d{1,6})")
AUTO_RESULT = re.compile(r"AUTO_BITRATE_RESULT (APPLIED|UNCONFIRMED|CURRENT|REJECTED) kbps=(\d{1,6})")
OBSERVATIONS = {
    "discovery": "安卓能在同一局域网发现已启动的 Windows 主机吗？",
    "first_pair": "两端核对确认码并在 Windows 允许后，安卓能进入桌面吗？",
    "trusted_launch": "退出后再点同一设备，能直接连接吗？",
    "interaction": "实际操作时，翻页、右键、滚动、拖动、键盘都生效吗？",
    "virtual_keyboard": "三指轻点打开虚拟键盘后，长按方向键能持续移动，按住 Ctrl 时用另一指能点选桌面文件，松开后能正常输入吗？",
    "virtual_keyboard_drag": "在串流画面上，按住键盘顶部拖到另一个角落，手指先别松开。此时整块键盘是否仍完整可见？收起键盘后，拖动侧边把手时它也保持可见吗？",
    "custom_keys_touch": "双指轻点固定的 A、B 是否各输入一次？长按 A 滑到按钮外是否仍保持按下且位置不变？松手、打开控制中心或切后台后是否立即释放？",
    "custom_keys_drag": "从「快捷键 → 调整位置」拖动固定按键，停住不松手时按键是否完整可见且电脑没有收到按键？点「完成」后按键是否在新位置正常响应，重连后仍保留位置？",
    "custom_keys_recording": "分别点选和录制 Alt、Ctrl+Alt，能否保存并固定？按住实体键盘 Ctrl 后开启录制，松开 Ctrl 再按 End，是否只录到 End？退出录制后在记事本按 A 是否只输入字母？",
    "custom_keys_computer": "选择电脑键盘后是否直接进入录制？若 Windows 未自动切换焦点，能否在电脑顶部选择允许或取消？等待超过 30 秒后按 Ctrl+Alt 能否录入？再按其他键是否保留 Ctrl+Alt？手机点确定能否保存并关闭标签？切换窗口或取消后是否保留原选键并忽略迟到的结果？",
    "virtual_wheel": "点「虚拟操控」开关旁的齿轮能否只进入设置，开关能否单独启停？切到仅轮盘 WASD，左手持续移动时，右手长按 Shift 或滑动画面视角是否正常？松手、打开控制中心或切后台后是否无卡键/方向偏移？",
    "virtual_gamepad": "切换至「精简手柄 / 完整手柄」，进入「调整布局与单键尺寸」拖拽、缩放并隐藏/恢复单个按键。完成后各摇杆、十字键、ABXY、扳机/肩键映射是否正常？",
    "direct_touch": "轻点能推进一句对白，原地长按能打开右键菜单，单指在网页正文上能滚动、在滑块上能拖动吗？",
    "stream_cursor": "在直接触控里隐藏系统指针后，切到触控板，再切回直接触控，画面里的箭头会先显示再隐藏吗？",
    "trackpad_sensitivity": "在控制中心把触控板灵敏度从 3.0× 调到 6.0×，滑动相同距离时，单指指针移动和三指拖动是否都变快？退出串流后，播放设置是否仍显示 6.0×？",
    "viewport": "双指放大后能移动到四角、点中可见按钮，并用「复位视图」恢复整幅桌面吗？",
    "audio": "从首句语音开始，声音连续、左右声道正确，且与画面同步吗？",
    "audio_route": "电脑和安卓原本都有音量时，在串流中依次选「仅手机或平板播放」「仅电脑播放」「两端同时播放」，实际出声的设备是否对应？",
    "audio_disconnect_sync": "选择跟随媒体音量，调低平板媒体音量后主动断开，Windows 音量百分比和静音状态是否对应？",
    "audio_disconnect_mute": "选择「保持电脑静音」并持续断网，经过重连期限后 Windows 是否静音且音量刻度保留？",
    "privacy_setup": "首次运行或升级后，Windows 主机能否离线准备防窥功能，并保持实体屏显示桌面直到你点「开启防窥模式」？",
    "privacy": "开启隐私后，每块物理屏都看不到桌面，而平板仍能正常翻页吗？",
    "privacy_devices": "手机和平板同时串流，一台断开后防窥仍开启，再由另一台从控制中心关闭时，实体屏能正确恢复吗？",
    "privacy_lock": "唯一在线设备在防窥时断网且重连超时后，实体屏恢复时是否显示 Windows 锁屏？",
    "reconnect": "短时断开 Wi-Fi 再恢复，能自动回到同一会话吗？",
    "desktop_after_restore": "持续断网直到超时，串流是否结束且实体屏恢复当前桌面？",
}
HOST_MARKERS = {
    "connect_events": "CLIENT CONNECTED",
    "disconnect_events": "CLIENT DISCONNECTED",
    "opus_initializations": "Opus initialized:",
}
ISSUES = {
    "encoder": r"encod|nvenc|amf|quicksync|h264|hevc",
    "audio": r"audio|opus|wasapi|sound",
    "display": r"display|monitor|topology",
    "capture": r"captur|dxgi|duplication",
    "connection": r"connect|socket|network|rtsp|port ",
    "identity": r"certificat|pairing|tls",
    "input": r"mouse|keyboard|input",
}

def execute(args, cwd=ROOT, timeout=30):
    return subprocess.run([str(arg) for arg in args], cwd=cwd, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, encoding="utf-8", errors="replace", timeout=timeout)


def source_version():
    if not shutil.which("git"):
        return None
    head = execute(["git", "rev-parse", "HEAD"])
    if head.returncode or not re.fullmatch(r"[0-9a-f]{40,64}", head.stdout.strip()):
        return None
    status = execute(["git", "status", "--porcelain"])
    return {"commit": head.stdout.strip(), "modified": bool(status.stdout) if not status.returncode else None}


def binary_identity():
    result = {}
    for name in ("FlashLink-Windows-x64.exe", "FlashLink-Windows-x64.zip", "FlashLink-Android-arm64.apk"):
        path = ROOT / "install" / name
        if path.is_file():
            digest = hashlib.sha256()
            with path.open("rb") as file:
                for chunk in iter(lambda: file.read(1024 * 1024), b""):
                    digest.update(chunk)
            result[name] = digest.hexdigest()
    return result


def jdk_tool(name):
    java_home = os.environ.get("JAVA_HOME")
    if java_home:
        binary = Path(java_home) / "bin" / (name + ".exe" if os.name == "nt" else name)
        if binary.is_file():
            return str(binary)
    return shutil.which(name)


def development():
    checks = {}
    cargo = shutil.which("cargo")
    flutter = os.environ.get("FLUTTER_BIN") or shutil.which("flutter")
    def check(name, args, cwd=ROOT):
        if not args[0]:
            checks[name] = {"status": "skipped", "reason": "tool_unavailable"}
            return
        print("·", name, flush=True)
        started = time.monotonic()
        try:
            run = execute(args, cwd, timeout=600)
        except (OSError, subprocess.TimeoutExpired) as exc:
            checks[name] = {"status": "failed", "reason": type(exc).__name__}
            return
        entry = {"status": "passed" if run.returncode == 0 else "failed",
                 "exit_code": run.returncode, "seconds": round(time.monotonic() - started, 2)}
        if run.returncode:
            print(run.stdout[-5000:], file=sys.stderr)
            if name == "rust_tests":
                entry["failed_tests"] = re.findall(r"^test ([\w:]+) \.\.\. FAILED$", run.stdout, re.M)
            entry["compiler_codes"] = sorted(set(re.findall(r"\berror\[(E\d{4})\]", run.stdout)))
            if "Operation not permitted" in run.stdout or "Permission denied" in run.stdout:
                entry["permission_error"] = True
        if name == "rust_tests":
            entry["test_counts"] = [int(v) for v in re.findall(r"test result: ok\. (\d+) passed", run.stdout)]
        if name in ("flutter_tests", "host_flutter_tests"):
            counts = re.findall(r"\b\d+:\d+ \+(\d+)(?: ~(\d+))?(?: -(\d+))?:", run.stdout)
            if counts:
                passed, skipped, failed = counts[-1]
                entry.update(passed=int(passed), skipped=int(skipped or 0), failed=int(failed or 0))
        checks[name] = entry

    check("android_report", [sys.executable, "-m", "unittest", "discover", "-s", "test", "-p", "test_android_report.py"])
    check("bundle_tests", [sys.executable, "-m", "unittest", "crates/host-windows/test_bundle.py"])
    check("rust_tests", [cargo, "test", "--locked", "--workspace"])
    check("client_ffi_build", [cargo, "build", "--locked", "-p", "flashlink-client"])
    check("flutter_analyze", [flutter, "analyze"], APP)
    check("host_flutter_analyze", [flutter, "analyze"], HOST_APP)
    libraries = {"Windows": "flashlink_client.dll", "Darwin": "libflashlink_client.dylib",
                 "Linux": "libflashlink_client.so"}
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    native = (ROOT / target / "debug" / libraries.get(platform.system(), "")).resolve()
    flutter_test = [flutter, "test", "--reporter", "expanded"]
    if checks["client_ffi_build"]["status"] == "passed":
        flutter_test.append("--dart-define=FLASHLINK_TEST_CLIENT_LIBRARY=" + str(native))
    check("flutter_tests", flutter_test, APP)
    check("host_flutter_tests", [flutter, "test", "--reporter", "expanded"], HOST_APP)
    android = ROOT / "apps/android/src"
    test_java = android / "test/java/com/limelight"
    with tempfile.TemporaryDirectory() as java_classes:
        for check_name, name in (("android_session", "FlashLinkSession"),
                                 ("android_recovery", "FlashLinkReconnect"),
                                 ("android_touch", "FlashLinkTouchGesture"),
                                 ("android_three_finger", "FlashLinkThreeFingerGesture"),
                                 ("android_trackpad_motion", "FlashLinkTrackpadMotion"),
                                 ("android_virtual_keyboard", "FlashLinkVirtualKeyboard"),
                                 ("android_virtual_wheel", "FlashLinkVirtualWheel"),
                                 ("android_gamepad_state", "FlashLinkGamepadState"),
                                 ("android_gamepad_layout", "FlashLinkGamepadLayout"),
                                 ("android_gamepad_controls", "FlashLinkGamepadControlsGeometry"),
                                 ("android_gamepad_status", "FlashLinkGamepadStatus"),
                                 ("android_custom_keys", "FlashLinkCustomKeys"),
                                 ("android_shortcut_capture", "FlashLinkShortcutCapture"),
                                 ("android_cursor", "FlashLinkCursor"),
                                 ("android_privacy", "FlashLinkPrivacyControl"),
                                 ("android_displays", "FlashLinkDisplayControl"),
                                 ("android_audio", "FlashLinkAudioControl"),
                                 ("android_live_setting", "FlashLinkLiveSetting"),
                                 ("android_adaptive_bitrate", "FlashLinkAdaptiveBitrate"),
                                 ("android_frame_rate", "FlashLinkFrameRate"),
                                 ("android_stream_metrics", "FlashLinkStreamMetrics"),
                                 ("android_playback_report", "FlashLinkPlaybackReport"),
                                 ("android_resolution", "FlashLinkResolution"),
                                 ("android_quality", "FlashLinkQuality"),
                                 ("android_settings_layout", "FlashLinkSettingsLayout"),
                                 ("android_control_orb", "FlashLinkOrbLayout")):
            compile_check = check_name + "_compile"
            check(compile_check, [jdk_tool("javac"), "-encoding", "UTF-8", "-sourcepath", android / "main/java", "-d", java_classes,
                  test_java / (name + "Test.java")])
            if checks[compile_check]["status"] == "passed":
                check(check_name + "_policy", [jdk_tool("java"), "-ea", "-Xcheck:jni",
                      f"-Djava.library.path={native.parent}", "-cp", java_classes, "com.limelight." + name + "Test"])
    return checks


def host_sample(path):
    # Read only a bounded log tail. Keep fixed markers, never export lines or device identities.
    try:
        if path is None or not path.is_file():
            return {"status": "unavailable", "reason": "host_log_missing"}
        with path.open("rb") as file:
            size = file.seek(0, os.SEEK_END)
            modified = os.fstat(file.fileno()).st_mtime
            file.seek(max(0, size - 2 * 1024 * 1024))
            lines = file.read().decode("utf-8", "replace").splitlines()
    except (FileNotFoundError, IsADirectoryError):
        return {"status": "unavailable", "reason": "host_log_missing"}
    except OSError as exc:
        return {"status": "unavailable", "reason": type(exc).__name__}
    counts = {key: sum(marker in line for line in lines) for key, marker in HOST_MARKERS.items()}
    modes = sorted(set(re.findall(r"Opus initialized: (\d{1,3} kHz, [1-8] channels?)", "\n".join(lines))))
    issues = Counter()
    for line in lines:
        if re.search(r"\b(?:Warning|Error|Fatal):", line):
            category = next((key for key, pattern in ISSUES.items() if re.search(pattern, line, re.I)), "other")
            issues[category] += 1
    return {"status": "collected", "log_tail_truncated": size > 2 * 1024 * 1024,
            "last_write_utc": datetime.fromtimestamp(modified, timezone.utc).isoformat(),
            "counts": counts, "opus_modes": modes, "issue_counts_including_startup_probes": issues}


def android_records(lines):
    # Full matches only. Never include the original line, PID, address or free-form text.
    for line in lines:
        match = LOGCAT.fullmatch(line)
        if not match:
            continue
        stamp = float(match[1])
        item = match[2].strip()
        if item in EVENTS:
            yield stamp, item, {}
        elif m := ATTEMPT.fullmatch(item):
            yield stamp, "PLAYBACK_ATTEMPT", {"attempt_no": int(m[1]), "recovery": m[2] == "true"}
        elif m := PLAYBACK_PATH.fullmatch(item):
            yield stamp, "PLAYBACK_PATH", {"path": None if m[1] == "unknown" else m[1],
                                           "transport": None if m[2] == "unknown" else m[2]}
        elif m := PRESENTED.fullmatch(item):
            yield stamp, "PLAYBACK_PRESENTED", {"attempt_no": int(m[1]), "player_first_frame_ms": int(m[2])}
        elif m := LOSS.fullmatch(item):
            yield stamp, "PLAYBACK_LOSS", {"attempt_no": int(m[1]), "reason": m[2]}
        elif m := STREAM_PATH.fullmatch(item):
            path, transport = {"direct": (None, "native"), "public_direct": ("public", "native"),
                               "bridge": (None, "bridge-v1"), None: (m[2], "quic-v2")}[m[1]]
            yield stamp, "STREAM_PATH", {"path": path, "transport": transport}
        elif m := RTT.fullmatch(item):
            yield stamp, "STREAM_RTT", {"rtt_ms": None if m[1] == "-1" else int(m[1]), "poor": m[2] == "true",
                                        "audio_underruns": None if m[3] == "-1" else int(m[3])}
        elif m := BITRATE.fullmatch(item):
            yield stamp, "STREAM_BITRATE", {"video_rx_kbps": int(m[1]), "auto": m[2] == "true",
                                            "ceiling_kbps": int(m[3]), "confirmed_kbps": int(m[4]) or None,
                                            "recommended_kbps": int(m[5]) or None, "pending_kbps": int(m[6]) or None}
        elif m := AUTO_RESULT.fullmatch(item):
            yield stamp, "AUTO_BITRATE_RESULT", {"result": m[1], "kbps": int(m[2]) or None}
        elif m := VIDEO.fullmatch(item):
            width, height, interval, received, rendered, lost, decode = map(int, m.groups())
            if width and height and interval:
                yield stamp, "VIDEO", {"size": f"{width}x{height}", "window_ms": interval, "received": received,
                                       "surface_frames": rendered, "lost": lost, "decode_ms_total": decode}


def android_samples(lines):
    start = attempt = previous_underruns = None
    attempts, changes = deque(maxlen=64), deque(maxlen=64)
    signals = deque(maxlen=600)  # RTT and bitrate arrive independently, about twice a second in total.
    events, recent = deque(maxlen=64), deque(maxlen=240)
    totals, dropped = {}, Counter()

    def keep(key, history, record):
        if len(history) == history.maxlen:
            dropped[key] += 1
        history.append(record)

    for stamp, kind, fields in android_records(lines):
        # New builds mark each attempt before connecting. For legacy logs the
        # only available boundary between user launches is STREAM_STARTED.
        opening = kind == "PLAYBACK_ATTEMPT"
        connected = kind in ("STREAM_STARTED", "STREAM_RESUMED")
        legacy_start = connected and (attempt is None or attempt["recovery"] is None)
        if (opening and not fields["recovery"]) or (legacy_start and kind == "STREAM_STARTED"):
            for history in (attempts, changes, signals, events, recent, totals, dropped):
                history.clear()
            start = attempt = None
        if start is None:
            start = stamp
        after = round(stamp - start, 2)
        if opening or legacy_start or attempt is None:
            number = fields.get("attempt_no", attempt["attempt_no"] + 1 if attempt else 1)
            if attempt and number <= attempt["attempt_no"]:
                continue
            attempt = {"attempt_no": number, "after_s": after, "recovery": fields.get("recovery"),
                       "connected": False, "path": None, "transport": None, "player_first_frame_ms": None,
                       "video_windows": 0, "received": 0, "surface_frames": 0, "lost": 0,
                       "rtt_samples": 0, "bitrate_samples": 0, "audio_underruns_delta": None}
            previous_underruns = None
            keep("attempts", attempts, attempt)
        if fields.get("attempt_no", attempt["attempt_no"]) != attempt["attempt_no"]:
            continue  # A late presentation or loss callback from a previous attempt.
        record = {"after_s": after, "attempt_no": attempt["attempt_no"], "event": kind, **fields}
        if kind in EVENTS:
            keep("events", events, {"after_s": after, "event": kind})
            if connected:
                attempt["connected"] = True
        elif kind == "STREAM_RTT":
            attempt["rtt_samples"] += 1
            underruns = fields["audio_underruns"]
            # Missing or reset AudioTrack counters start a new baseline. A
            # lone reading cannot establish a delta, even when it is zero.
            if previous_underruns is not None and underruns is not None and underruns >= previous_underruns:
                delta = underruns - previous_underruns
                attempt["audio_underruns_delta"] = (attempt["audio_underruns_delta"] or 0) + delta
            previous_underruns = underruns
            keep("signals", signals, record)
        elif kind == "STREAM_BITRATE":
            attempt["bitrate_samples"] += 1
            keep("signals", signals, record)
        elif kind == "VIDEO":
            attempt["video_windows"] += 1
            for field in ("received", "surface_frames", "lost"):
                attempt[field] += fields[field]
            size = fields["size"]
            if size not in totals and len(totals) >= 64:
                dropped["video_windows"] += 1
                continue
            totals.setdefault(size, Counter()).update(
                windows=1, window_ms=fields["window_ms"], received=fields["received"],
                rendered=fields["surface_frames"], lost=fields["lost"], decode_ms_total=fields["decode_ms_total"])
            keep("recent_video_windows", recent, {"after_s": after, "attempt_no": attempt["attempt_no"], **fields})
        else:
            if kind == "STREAM_PATH" and (attempt["path"] is not None
                                         or attempt["transport"] not in (None, fields["transport"])):
                continue  # Prefer the negotiated PLAYBACK_PATH over the coarser legacy label.
            if kind in ("PLAYBACK_PATH", "STREAM_PATH", "PLAYBACK_PRESENTED", "PLAYBACK_LOSS"):
                attempt.update(fields)
            keep("changes", changes, record)
    for group in totals.values():
        group["mean_received_fps"] = round(1000 * group["received"] / group["window_ms"], 2)
        group["mean_surface_fps"] = round(1000 * group["rendered"] / group["window_ms"], 2)
    return {"status": "collected" if attempts else "unavailable",
            "observed_from_utc": datetime.fromtimestamp(start, timezone.utc).isoformat() if start is not None else None,
            "events": list(events), "video": totals, "recent_video_windows": list(recent),
            "playback": {"attempts": list(attempts), "changes": list(changes),
                         "signals": list(signals), "dropped": dropped}}


def android_report(adb):
    def adb_run(*args):
        return execute([adb, *args], timeout=30)
    devices = adb_run("get-state")
    if devices.returncode or devices.stdout.strip() != "device":
        return {"status": "unavailable", "reason": "select_one_authorized_device_with_ANDROID_SERIAL"}
    for package in ("io.github.ricardomin.flashlink", "dev.flashlink.demo.debug"):
        version = adb_run("shell", "dumpsys", "package", package)
        installed = re.search(r"\bversionCode=(\d+)", version.stdout)
        if installed:
            break
    else:
        return {"status": "unavailable", "reason": "flashlink_package_missing"}
    uid = re.search(r"\b(?:userId|appId)=(\d+)", version.stdout)
    switches = []
    options = adb_run("logcat", "--help").stdout
    filter_uid = None
    if uid and re.search(r"\buid\b", options):
        current_user = adb_run("shell", "am", "get-current-user").stdout.strip()
        if current_user.isdecimal():
            app_uid = str(int(current_user) * 100000 + int(uid[1]) % 100000)
            if "--uid" in options:
                switches = ["--uid=" + app_uid]
            else:
                # Android 11 can print the owning UID but cannot filter on it.
                # Using only the current PID would lose a previous player process.
                switches = ["-v", "uid"]
                filter_uid = app_uid
    if not switches and "--pid" in options:
        pid = adb_run("shell", "pidof", "-s", package).stdout.strip()
        if re.fullmatch(r"[1-9][0-9]{0,9}", pid):
            switches = ["--pid=" + pid]
    if not switches:
        return {"status": "unavailable", "reason": "flashlink_logcat_scope_unavailable"}
    log = adb_run("logcat", "-d", "-v", "epoch", *switches, "-s", "FlashLinkSession:D")
    if log.returncode:
        return {"status": "unavailable", "reason": "logcat_failed"}
    lines = log.stdout.splitlines()
    if filter_uid is not None:
        # epoch UID PID TID level tag message. Discard other UIDs before parsing.
        lines = (parts[0] + " " + parts[2] for line in lines
                 if len(parts := line.split(maxsplit=2)) == 3 and parts[1] == filter_uid)
    result = android_samples(lines)
    result["android_package"] = package
    result["android_build_code"] = int(installed[1])
    paths = adb_run("shell", "pm", "path", package)
    if paths.returncode == 0:
        for line in paths.stdout.splitlines():
            # Android's shell reconstructs its arguments as a command. Accept only
            # an APK path under /data/app and exclude traversal or shell syntax.
            match = re.fullmatch(r"package:(/data/app/(?:[A-Za-z0-9_~=+.-]+/)+base\.apk)", line.strip())
            if not match or any(part in (".", "..") for part in match[1].split("/")):
                continue
            checksum = adb_run("shell", "toybox", "sha256sum", match[1])
            digest = re.fullmatch(r"([0-9a-fA-F]{64})\s+" + re.escape(match[1]), checksum.stdout.strip())
            if checksum.returncode == 0 and digest:
                result["installed_apk_sha256"] = digest[1].lower()
            break
    result["emulator"] = adb_run("shell", "getprop", "ro.kernel.qemu").stdout.strip() == "1" or (
        adb_run("shell", "getprop", "ro.boot.qemu").stdout.strip() == "1")
    if result["status"] == "unavailable":
        result["reason"] = "no_flashlink_stream_events_in_log_buffer"
    return result


def privacy_events(log):
    if not log:
        return []
    path = log.with_name("privacy-events.log")
    if not path.is_file():
        return []
    with path.open("rb") as file:
        size = file.seek(0, os.SEEK_END)
        file.seek(max(0, size - 16384))
        lines = file.read().decode("ascii", errors="replace").splitlines()[-256:]
    events = []
    for line in lines:
        match = re.fullmatch(r"(\d{1,12})\s+(private|lost|resumed|locking|locked|restored|restore_pending|display_reapplied|guard_(?:pipe_closed|display_changed|display_timeout|display_without_lease|desktop_unavailable|engine_exited|lease_expired|user_end|lock_on_exit|waiting_for_lock|lock_confirmed|local_restore_confirmed|owner_unavailable|management_unavailable))", line)
        if match:
            events.append({"unix_seconds": int(match[1]), "event": match[2]})
    return events


def privacy_display_log(log):
    if not log:
        return []
    path = log.with_name("privacy-display.log")
    if not path.is_file():
        return []
    with path.open("rb") as file:
        size = file.seek(0, os.SEEK_END)
        file.seek(max(0, size - 32768))
        lines = file.read().decode("ascii", errors="replace").splitlines()[-256:]
    pattern = re.compile(r"^\d{1,12}\s+phase=[a-z_]+(?:\s+[a-z_]+=[-0-9a-zA-Z_,/:]+)+$")
    return [line for line in lines if pattern.fullmatch(line)]


def field(args):
    path = args.host_log
    if path is None and os.name == "nt" and os.environ.get("LOCALAPPDATA"):
        path = Path(os.environ["LOCALAPPDATA"]) / "FlashLink/DemoHost/flashlink-sunshine.log"
    host = host_sample(path)
    previous_path = path.with_name("flashlink-sunshine-previous.log") if path and path.name == "flashlink-sunshine.log" else None
    previous = host_sample(previous_path)
    try:
        privacy = privacy_events(path)
    except OSError:
        privacy = []
    try:
        display_log = privacy_display_log(path)
    except OSError:
        display_log = []
    android = {"status": "not_requested"}
    if args.android:
        adb = os.environ.get("ADB") or shutil.which("adb")
        if adb:
            try:
                android = android_report(adb)
            except (OSError, subprocess.TimeoutExpired) as exc:
                android = {"status": "unavailable", "reason": type(exc).__name__}
        else:
            android = {"status": "unavailable", "reason": "adb_missing"}
    seen = dict.fromkeys(OBSERVATIONS, "not_tested")
    if args.observe:
        print("请按实际观察输入 y 通过、n 失败，回车跳过。")
        for key, prompt in OBSERVATIONS.items():
            while True:
                try:
                    value = input(prompt + " [y/n/回车] ").strip().lower()
                except EOFError:
                    value = ""
                if value in ("y", "n", ""):
                    seen[key] = {"y": "passed", "n": "failed", "": "not_tested"}[value]
                    break
    host["platform"] = args.host_platform or ("windows" if os.name == "nt" and args.host_log is None else "unknown")
    return {"host": host, "previous_stream_log": previous, "privacy_events": privacy, "privacy_display_log": display_log, "android": android, "observations": seen}


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--mode", choices=("dev", "field"), default="field" if os.name == "nt" else "dev")
    cli.add_argument("--host-log", type=Path, help="Sunshine log from a test run (field mode)")
    cli.add_argument("--host-platform", choices=("windows", "linux-test"), help="origin of an imported host log")
    cli.add_argument("--android", action="store_true", help="read FlashLink metrics from one USB/ADB device")
    cli.add_argument("--observe", action="store_true", help="record optional physical-device observations")
    cli.add_argument("--output", type=Path, default=ROOT / "testdata")
    args = cli.parse_args()
    if args.mode == "dev" and (args.host_log or args.host_platform or args.android or args.observe):
        cli.error("host logs, --android and --observe require --mode field")
    now = datetime.now(timezone.utc)
    report = {"schema_version": 1, "mode": args.mode, "created_utc": now.isoformat(),
              "platform": platform.system(), "os_release": platform.release(), "arch": platform.machine(),
              "source": source_version()}
    if args.mode == "dev":
        results = development()
        report["checks"] = results
        states = {item["status"] for item in results.values()}
        code = 1 if "failed" in states else 2 if "skipped" in states else 0
    else:
        results = field(args)
        report.update(results)
        report["local_package_sha256"] = binary_identity()
        seen = set(results["observations"].values())
        collected = any(results[k]["status"] == "collected" for k in ("host", "previous_stream_log", "android"))
        incomplete = ((args.android and results["android"]["status"] != "collected") or
                      (args.host_log is not None and results["host"]["status"] != "collected"))
        code = 1 if "failed" in seen else 2 if incomplete or (not collected and "passed" not in seen) else 0
    args.output.mkdir(parents=True, exist_ok=True)
    prefix = f"{args.mode}-{now:%Y%m%dT%H%M%SZ}-"
    with tempfile.NamedTemporaryFile(mode="w", dir=args.output, prefix=prefix, suffix=".tmp",
                                     encoding="utf-8", delete=False) as file:
        json.dump(report, file, indent=2, ensure_ascii=False)
        file.write("\n")
    destination = Path(file.name).with_suffix(".json")
    os.replace(file.name, destination)
    print(destination)
    return code


if __name__ == "__main__":
    sys.exit(main())
