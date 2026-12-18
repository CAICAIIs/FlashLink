"""Bind the macOS CLI engine to the in-tree source and local build tools."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess

ROOT = Path(__file__).resolve().parents[2]
HOST = ROOT / "engines/host"
MANIFEST = "flashlink-engine.json"
BUILD_FILES = ("crates/host-macos/build-engine.sh", "crates/host-macos/engine_manifest.py")


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def inputs():
    def files(option):
        names = subprocess.check_output(
            ["git", "ls-files", option, "-z", "--", "engines/host", *BUILD_FILES], cwd=ROOT
        )
        return names.decode().split("\0")[:-1]

    names = files("--cached")
    if not set((*BUILD_FILES, "engines/host/build.sh", "engines/host/CMakeLists.txt")).issubset(names):
        raise ValueError("Incomplete checkout or untracked build scripts")
    for name in files("--others"):
        p = Path(name)
        if p.name.lower() == "cmakelists.txt" or p.suffix.lower() in {
            ".m", ".mm", ".c", ".cpp", ".cc", ".h", ".hpp", ".inc", ".in", ".cmake", ".plist"
        }:
            raise ValueError(f"Untracked engine input: {name}")
    digest = hashlib.sha256()
    for name in sorted(names):
        path = ROOT / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"Missing or linked engine input: {name}")
        digest.update(name.encode() + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    version = re.search(r"project\(FlashLinkHost VERSION ([0-9.]+) ", (HOST / "CMakeLists.txt").read_text())
    if not version:
        raise ValueError("Missing host engine version")
    return {
        "platform": "macos", "architecture": platform.machine(), "deployment_target": "14.2",
        "configuration": "Release", "version": version[1], "source_sha256": digest.hexdigest(),
        "compiler": output("xcrun", "clang++", "--version").splitlines()[0],
        "sdk": output("xcrun", "--sdk", "macosx", "--show-sdk-version"),
        "cmake": output("cmake", "--version").splitlines()[0],
        "packages": output("brew", "list", "--versions", "openssl@3", "opus", "nlohmann-json").splitlines(),
    }


def build_id(recipe):
    data = json.dumps(recipe, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(data.encode()).hexdigest()


def manifest(directory, recipe):
    identity = build_id(recipe)
    engine = directory / "FlashLinkStream"
    image = engine.read_bytes()
    marker = f"FlashLink-Build-ID={identity}\0".encode()
    if (not os.access(engine, os.X_OK) or engine.is_symlink() or marker not in image
            or b"FlashLink Stream Engine " not in image or b"test-local-management" in image):
        raise ValueError("Expected the managed FlashLinkStream release built from the current inputs")
    for name, source in [("Sunshine-LICENSE", "LICENSE"), ("NOTICE", "NOTICE"),
                         ("assets/box.png", "src_assets/common/assets/box.png"),
                         ("assets/desktop.png", "src_assets/common/assets/desktop.png")]:
        if (directory / name).read_bytes() != (HOST / source).read_bytes():
            raise ValueError(f"Incorrect staged file: {name}")
    return {"schema": 1, "inputs": recipe, "build_id": identity,
            "sha256": hashlib.sha256(image).hexdigest(), "marker_offset": image.index(marker)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "record", "verify"))
    parser.add_argument("directory", type=Path, nargs="?")
    args = parser.parse_args()
    try:
        recipe = inputs()
        if args.action == "prepare":
            print(build_id(recipe))
            return
        if not args.directory:
            parser.error("Missing engine directory")
        record = manifest(args.directory, recipe)
        path = args.directory / MANIFEST
        if args.action == "record":
            if os.environ.get("FLASHLINK_ENGINE_BUILD_ID") != record["build_id"]:
                raise ValueError("Engine inputs changed during compilation")
            path.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        elif json.loads(path.read_text(encoding="utf-8")) != record:
            raise ValueError("Stale engine manifest. Run build-engine.sh again.")
        print(f"{args.directory.resolve() / 'FlashLinkStream'} {record['build_id']}")
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
