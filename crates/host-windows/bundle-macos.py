#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Assemble self-contained FlashLink.app and FlashLink-macOS-arm64.dmg for macOS."""

import argparse
import json
import plistlib
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
HOST_UI_DIR = ROOT / "apps/flashlink_host"
RUNNER_OVERLAY = HOST_UI_DIR / "macos-runner"
ICON_PNG = ROOT / "design/icon/flashlink-icon-1024.png"
VERSIONS_FILE = ROOT / "release/versions.json"
NOTICE_FILE = ROOT / "crates/host-windows/assets/NOTICE.txt"


def run(cmd: list[str], cwd: Path | None = None) -> None:
    print("+", " ".join(cmd), flush=True)
    subprocess.run(cmd, cwd=cwd, check=True)


def build_icns(png_path: Path, icns_out: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="flashlink-icon-") as tmp:
        iconset = Path(tmp) / "AppIcon.iconset"
        iconset.mkdir()
        sizes = [
            (16, "icon_16x16.png"),
            (32, "icon_16x16@2x.png"),
            (32, "icon_32x32.png"),
            (64, "icon_32x32@2x.png"),
            (128, "icon_128x128.png"),
            (256, "icon_128x128@2x.png"),
            (256, "icon_256x256.png"),
            (512, "icon_256x256@2x.png"),
            (512, "icon_512x512.png"),
            (1024, "icon_512x512@2x.png"),
        ]
        for size, filename in sizes:
            run(
                [
                    "sips",
                    "-z",
                    str(size),
                    str(size),
                    str(png_path),
                    "--out",
                    str(iconset / filename),
                ]
            )
        run(["iconutil", "-c", "icns", str(iconset), "-o", str(icns_out)])


def prepare_flutter_runner(refresh: bool) -> None:
    macos_dir = HOST_UI_DIR / "macos"
    if refresh and macos_dir.exists():
        shutil.rmtree(macos_dir)
    if not macos_dir.exists():
        run(
            [
                "flutter",
                "create",
                "--platforms=macos",
                "--org",
                "io.github.ricardomin",
                "--project-name",
                "flashlink_host",
                ".",
            ],
            cwd=HOST_UI_DIR,
        )
    runner_dir = macos_dir / "Runner"
    for name in [
        "AppDelegate.swift",
        "MainFlutterWindow.swift",
        "DebugProfile.entitlements",
        "Release.entitlements",
    ]:
        shutil.copy2(RUNNER_OVERLAY / name, runner_dir / name)

    # Also update the Xcode AppIcon asset set so Xcode embeds the FlashLink icon.
    appiconset = runner_dir / "Assets.xcassets/AppIcon.appiconset"
    if appiconset.is_dir() and ICON_PNG.is_file():
        for size in [16, 32, 64, 128, 256, 512, 1024]:
            target = appiconset / f"app_icon_{size}.png"
            if target.exists():
                run(
                    [
                        "sips",
                        "-z",
                        str(size),
                        str(size),
                        str(ICON_PNG),
                        "--out",
                        str(target),
                    ]
                )


def build_flutter_ui(skip_build: bool, refresh_runner: bool) -> Path:
    if not skip_build:
        prepare_flutter_runner(refresh_runner)
        run(["flutter", "pub", "get"], cwd=HOST_UI_DIR)
        run(["flutter", "build", "macos", "--release"], cwd=HOST_UI_DIR)
    products = HOST_UI_DIR / "build/macos/Build/Products/Release"
    apps = list(products.glob("*.app"))
    if not apps:
        raise FileNotFoundError(f"No built macOS .app found under {products}")
    return apps[0]


def assemble_app(
    built_ui_app: Path,
    host_bin: Path,
    wan_bridge: Path,
    sunshine_app: Path,
    staging_app: Path,
) -> None:
    if staging_app.exists():
        shutil.rmtree(staging_app)
    staging_app.parent.mkdir(parents=True, exist_ok=True)
    run(["ditto", str(built_ui_app), str(staging_app)])

    resources = staging_app / "Contents/Resources"
    bin_dir = resources / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)

    dst_host = bin_dir / "flashlink-host"
    dst_bridge = bin_dir / "wan_bridge"
    shutil.copy2(host_bin, dst_host)
    shutil.copy2(wan_bridge, dst_bridge)
    dst_host.chmod(0o755)
    dst_bridge.chmod(0o755)

    dst_sunshine = resources / "Sunshine.app"
    if dst_sunshine.exists():
        shutil.rmtree(dst_sunshine)
    run(["ditto", str(sunshine_app), str(dst_sunshine)])

    if NOTICE_FILE.is_file():
        shutil.copy2(NOTICE_FILE, resources / "NOTICE.txt")

    if ICON_PNG.is_file():
        build_icns(ICON_PNG, resources / "AppIcon.icns")

    versions = json.loads(VERSIONS_FILE.read_text(encoding="utf-8"))
    meta = versions.get("macos") or versions["windows"]
    plist_path = staging_app / "Contents/Info.plist"
    with plist_path.open("rb") as f:
        info = plistlib.load(f)
    info["CFBundleName"] = "FlashLink"
    info["CFBundleDisplayName"] = "FlashLink"
    info["CFBundleIdentifier"] = "io.github.ricardomin.flashlink.host"
    info["CFBundleShortVersionString"] = str(meta["version"])
    info["CFBundleVersion"] = str(meta["build"])
    info["CFBundleIconFile"] = "AppIcon"
    info["NSLocalNetworkUsageDescription"] = (
        "FlashLink 需要访问本地网络以发现并与同一局域网或手机热点中的设备配对。"
    )
    info["NSScreenCaptureUsageDescription"] = (
        "FlashLink 需要屏幕录制权限以向已授权的手机或平板串流此 Mac 桌面。"
    )
    info["NSHumanReadableCopyright"] = "Copyright © FlashLink Contributors (GPL-3.0-only)"
    with plist_path.open("wb") as f:
        plistlib.dump(info, f)

    # Ad-hoc sign bundled executables and outer app bundle for Apple Silicon execution.
    run(["codesign", "--force", "--sign", "-", str(dst_host)])
    run(["codesign", "--force", "--sign", "-", str(dst_bridge)])
    run(
        [
            "codesign",
            "--force",
            "--sign",
            "-",
            "--entitlements",
            str(RUNNER_OVERLAY / "Release.entitlements"),
            str(staging_app),
        ]
    )


def create_dmg(app_path: Path, dmg_path: Path) -> None:
    dmg_path.parent.mkdir(parents=True, exist_ok=True)
    if dmg_path.exists():
        dmg_path.unlink()
    with tempfile.TemporaryDirectory(prefix="flashlink-dmg-") as tmp:
        stage = Path(tmp) / "FlashLink"
        stage.mkdir()
        run(["ditto", str(app_path), str(stage / "FlashLink.app")])
        (stage / "Applications").symlink_to("/Applications")
        run(
            [
                "hdiutil",
                "create",
                "-volname",
                "FlashLink",
                "-srcfolder",
                str(stage),
                "-ov",
                "-format",
                "UDZO",
                str(dmg_path),
            ]
        )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host-bin", type=Path, required=True, help="Path to flashlink-host binary")
    parser.add_argument("--wan-bridge", type=Path, required=True, help="Path to wan_bridge binary")
    parser.add_argument("--sunshine-app", type=Path, required=True, help="Path to Sunshine.app bundle")
    parser.add_argument("--output-dmg", type=Path, required=True, help="Output .dmg path")
    parser.add_argument("--output-app", type=Path, help="Optional path to keep assembled FlashLink.app")
    parser.add_argument("--skip-flutter-build", action="store_true")
    parser.add_argument("--refresh-runner", action="store_true")
    args = parser.parse_args()

    built_ui_app = build_flutter_ui(args.skip_flutter_build, args.refresh_runner)
    with tempfile.TemporaryDirectory(prefix="flashlink-stage-") as tmp:
        staging_app = args.output_app if args.output_app else Path(tmp) / "FlashLink.app"
        assemble_app(
            built_ui_app,
            args.host_bin.resolve(),
            args.wan_bridge.resolve(),
            args.sunshine_app.resolve(),
            staging_app,
        )
        create_dmg(staging_app, args.output_dmg.resolve())
        print(f"Packaged macOS installer: {args.output_dmg}")


if __name__ == "__main__":
    main()
