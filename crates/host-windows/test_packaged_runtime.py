# SPDX-License-Identifier: GPL-3.0-only
"""Verify built Windows packages, the administrative MSI image and the real launcher cache."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import time
import zipfile


ROOT = Path(__file__).resolve().parents[2]
ASSETS = ROOT / "crates/host-windows/assets"
SOURCE = ROOT / "engines/host/src_assets"
DOWNLOAD = "FlashLink-Windows-x64"
PREFIX = "Sunshine/"
MANIFEST = "flashlink-engine.json"
RUNNER = "tools/sunshinesvc.exe"
MSI = "tools/flashlink-stream-runtime.msi"
ENGINE = "FlashLinkStream.exe"
LEGACY = "sunshine.exe"
OLD_ZIP = "7dcde884e30b9bcbe4ae6862e3d8d7a16784f4608a1c5a40d5a4f050c58845fe"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unpack_download(path):
    data = path.read_bytes()
    size, notices, magic = struct.unpack("<QQ16s", data[-32:])
    offset = len(data) - 32 - notices - size
    if magic != b"FLASHLINK-PACK-1" or not size or not notices or offset <= 0:
        raise ValueError(f"Invalid single-file footer in {path}")
    return digest(data[:offset]), data[offset:offset + size], data[offset + size:-32]


def archive_files(archive, portable=False):
    files = {}
    for item in archive.infolist():
        if item.is_dir():
            continue
        if not item.filename.startswith(PREFIX):
            if portable and not item.filename.lower().startswith(PREFIX.lower()):
                continue
            raise ValueError(f"Unexpected archive path {item.filename}")
        name = item.filename[len(PREFIX):]
        if name in files or not item.file_size:
            raise ValueError(f"Duplicate or empty runtime member {name}")
        files[name] = digest(archive.read(item))
    return files


def disk_files(folder):
    return {path.relative_to(folder).as_posix(): digest(path.read_bytes())
            for path in folder.rglob("*") if path.is_file()}


def compare(label, actual, expected):
    if actual != expected:
        changed = sorted(k for k in expected.keys() & actual.keys() if actual[k] != expected[k])
        raise ValueError(f"{label}: missing={sorted(expected.keys() - actual.keys())}, "
                         f"extra={sorted(actual.keys() - expected.keys())}, changed={changed}")


def verify_downloads(directory, stage, msi_layout, *, legacy_bridge=True):
    host, embedded, notices = unpack_download(directory / f"{DOWNLOAD}.exe")
    with zipfile.ZipFile(io.BytesIO(embedded)) as archive:
        files = archive_files(archive)
        record = json.loads(archive.read(PREFIX + MANIFEST))
    if record != json.loads((stage / MANIFEST).read_bytes()):
        raise ValueError("Embedded engine manifest differs from the staged build")

    # Build the expected list independently of the packager, including all nested shaders.
    shaders = disk_files(SOURCE / "windows/assets/shaders")
    if len(shaders) != 34:
        raise ValueError(f"Review the Windows shader set (expected 34, found {len(shaders)})")
    assets = {f"assets/shaders/{name}": value for name, value in shaders.items()}
    for name in ("box.png", "desktop.png"):
        assets[f"assets/{name}"] = digest((SOURCE / "common/assets" / name).read_bytes())
    assets["assets/apps.json"] = digest((ASSETS / "desktop-apps.json").read_bytes())
    shared = {**assets, RUNNER: digest((stage / "sunshinesvc.exe").read_bytes()), MANIFEST: files[MANIFEST]}
    engine = digest((stage / "sunshine.exe").read_bytes())
    expected = {**shared, ENGINE: engine, MSI: files[MSI], "flashlink-player.exe": files["flashlink-player.exe"]}
    if legacy_bridge:
        expected["wan_bridge.exe"] = files["wan_bridge.exe"]
    compare("Embedded runtime", files, expected)
    compare("MSI runtime", disk_files(msi_layout), {**shared, LEGACY: engine,
            "machine-stream.conf": digest((ASSETS / "machine-stream.conf").read_bytes())})

    with zipfile.ZipFile(directory / f"{DOWNLOAD}.zip") as archive:
        portable = archive.read("FlashLink.exe")
        if digest(portable) != host:
            raise ValueError("Portable and single-file hosts differ")
        if legacy_bridge and files["wan_bridge.exe"].encode() not in portable:
            raise ValueError("Windows host does not pin the packaged bridge")
        launcher = archive.read(PREFIX + LEGACY)
        if not launcher.startswith(b"MZ") or digest(launcher) == engine:
            raise ValueError("Invalid portable compatibility launcher")
        compare("Portable runtime", archive_files(archive, portable=True), {**files, LEGACY: digest(launcher)})
        provenance = archive.read("licenses/host/windows-runtime.json").decode("utf-8")
        if provenance not in notices.decode("utf-8-sig"):
            raise ValueError("Runtime source notice missing from single-file download")
        inventory = json.loads(provenance)
        compare("Runtime inventory", {k: v["sha256"] for k, v in inventory[PREFIX].items()}, files)
        compare("Launcher inventory", {k: v["sha256"] for k, v in inventory["portable_only"].items()},
                {LEGACY: digest(launcher)})
    print(f"Verified {len(files)} runtime files, {len(shaders)} shaders, {len(embedded)} embedded ZIP bytes.")
    return files, digest(embedded), digest(notices)


def launch(root, phase, expected, zip_hash, notice_hash):
    import msvcrt

    app = root / "Application"
    current = root / "Engines/Current"
    marker = current / ".zip-sha256"
    notices = app / "OpenSourceNotices.txt"
    notices.unlink(missing_ok=True)
    # The Flutter handshake is covered separately. Exercise prepare_engine() without
    # --sunshine. Profile::prepare rejects '#' before it can start a streaming host.
    profile = root / "测试 #profile"
    profile.mkdir(exist_ok=True)
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("FLASHLINK_")}
    env.update(LOCALAPPDATA=str(root), APPDATA=str(root), TEMP=str(root), TMP=str(root),
               FLASHLINK_HOST_UI_EXE=str(root / "no-frontend.exe"),
               PATH=os.environ["SystemRoot"] + r"\System32;" + os.environ["SystemRoot"])
    startup = subprocess.STARTUPINFO()
    startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    startup.wShowWindow = subprocess.SW_HIDE
    start = time.perf_counter()
    # Read-only helpers can briefly outlive the launcher and keep its cwd open.
    # Use a stable cwd outside the temporary profile so cleanup cannot race them.
    with subprocess.Popen([app / "FlashLink.exe", "--tray", "--state-dir", profile],
                          cwd=ROOT, env=env, startupinfo=startup) as process:
        try:
            while True:
                if process.poll() is not None or time.perf_counter() - start > 45:
                    raise RuntimeError(f"{phase}: launcher exited or cache preparation timed out")
                # The launcher rewrites the notices while holding unpack.lock on
                # every run, including reuse when the marker already exists.
                if notices.is_file() and notices.stat().st_size:
                    try:
                        with (root / "Engines/unpack.lock").open("r+b") as lock:
                            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
                            break
                    except PermissionError:
                        pass
                time.sleep(.01)
            elapsed = (time.perf_counter() - start) * 1000
        finally:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=10)
    if marker.read_text().strip() != zip_hash or digest(notices.read_bytes()) != notice_hash:
        raise ValueError(f"{phase}: invalid runtime marker or notices")
    cached = disk_files(current)
    del cached[".zip-sha256"]
    compare(phase, cached, {PREFIX + name: value for name, value in expected.items()})
    if (profile / "flashlink-demo.conf").exists():
        raise RuntimeError(f"{phase}: unexpectedly provisioned a streaming profile")
    print(f"{phase}: launcher to verified cache release {elapsed:.1f} ms (10 ms polling)")


def exercise_cache(directory, files, zip_hash, notice_hash):
    with tempfile.TemporaryDirectory(prefix="flashlink-runtime-") as sandbox:
        root = Path(sandbox) / "中文 安装"
        app = root / "Application"
        app.mkdir(parents=True)
        shutil.copyfile(directory / f"{DOWNLOAD}.exe", app / "FlashLink.exe")
        (root / ".flashlink-install.json").write_text('{"desktop":false,"menu":false,"tray":false}')
        current = root / "Engines/Current"
        runtime = current / "Sunshine"

        def run(phase):
            launch(root, phase, files, zip_hash, notice_hash)

        run("first extraction")
        engine = runtime / ENGINE
        os.utime(engine, (1600000000, 1600000000))
        stamp = engine.stat().st_mtime_ns
        run("cache reuse")
        if engine.stat().st_mtime_ns != stamp:
            raise ValueError("Unchanged runtime was extracted again")

        shader = runtime / next(name for name in files if name.startswith("assets/shaders/"))
        data = shader.read_bytes()
        shader.write_bytes(bytes([data[0] ^ 1]) + data[1:])
        run("same-size shader corruption")
        (runtime / "assets/desktop.png").unlink()
        run("missing desktop image")
        (runtime / "tools/unexpected.DLL").write_bytes(b"obsolete")
        run("unregistered service DLL")
        runner = runtime / RUNNER
        data = runner.read_bytes()
        runner.write_bytes(bytes([data[0] ^ 1]) + data[1:])
        run("same-size service executable corruption")

        # Seed the actual v1.3.0 cache when the pinned release is still in the tree.
        # A later release must still exercise replacement of a stale cache.
        current.rename(root / "pre-upgrade")
        current.mkdir()
        reference = ROOT / "install" / f"{DOWNLOAD}.exe"
        previous = unpack_download(reference)[1] if reference.is_file() else b""
        if digest(previous) == OLD_ZIP:
            with zipfile.ZipFile(io.BytesIO(previous)) as archive:
                archive.extractall(current)
            phase = "v1.3.0 cache upgrade"
        else:
            (runtime / "assets/web").mkdir(parents=True)
            (runtime / "assets/web/index.html").write_bytes(b"obsolete")
            (runtime / "zlib1.dll").write_bytes(b"obsolete")
            phase = "stale cache upgrade"
        (current / ".zip-sha256").write_text(OLD_ZIP)
        run(phase)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package-directory", type=Path, required=True)
    parser.add_argument("--engine-dir", type=Path, required=True)
    parser.add_argument("--msi-layout", type=Path, required=True)
    parser.add_argument("--no-legacy-bridge", action="store_true")
    args = parser.parse_args()
    verified = verify_downloads(args.package_directory, args.engine_dir, args.msi_layout,
                                legacy_bridge=not args.no_legacy_bridge)
    exercise_cache(args.package_directory, *verified)
