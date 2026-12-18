"""Bind both Windows executables to the same tracked inputs, toolchain and build options."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[2]
MANIFEST = "flashlink-engine.json"
BINARIES = {"sunshine.exe": b"FlashLink Stream Engine ",
            "sunshinesvc.exe": b"FlashLink Stream Service "}
BUILD_FILES = (
    "apps/flashlink_host/windows/runner/resources/app_icon.ico",
    "crates/host-windows/build-engine.sh",
    "crates/host-windows/engine_manifest.py",
)
PACKAGES = ("binutils", "cmake", "cppwinrt", "gcc", "minhook", "ninja", "nlohmann-json",
            "libvpl", "openssl", "opus", "pkgconf")
OPTIONS = {"target": "x86_64-w64-mingw32", "environment": "UCRT64", "generator": "Ninja",
           "configuration": "Release", "targets": ["sunshine", "sunshinesvc"], "strip": True}


def toolchain():
    """Record MSYS2 package versions without baking local installation paths into the ID."""
    target = subprocess.check_output(["g++", "-dumpmachine"], text=True).strip()
    if target != OPTIONS["target"] or os.environ.get("MSYSTEM") != OPTIONS["environment"]:
        raise ValueError("Expected the MSYS2 UCRT64 x86_64 toolchain")
    packages = subprocess.check_output(["pacman", "-Q"], encoding="utf-8").splitlines()
    installed = {name.lower(): version for name, version in (line.split() for line in packages)}
    prefix = "mingw-w64-ucrt-x86_64-"
    missing = [name for name in PACKAGES if prefix + name not in installed]
    if missing:
        raise ValueError(f"Missing UCRT64 build packages: {', '.join(missing)}")
    return {name: installed[prefix + name] for name in PACKAGES}


def inputs(root, versions):
    if (not isinstance(versions, dict) or versions.keys() != set(PACKAGES)
            or not all(isinstance(v, str) and v.strip() for v in versions.values())):
        raise ValueError("Invalid engine toolchain record")

    def files(*options):
        cmd = ["git", "ls-files", "-z", *options, "--", "engines/host", *BUILD_FILES]
        return subprocess.check_output(cmd, cwd=root).decode("utf-8").split("\0")[:-1]

    # Use the index for membership, then hash the actual files seen by the compiler.
    # This also detects unstaged edits without depending on a branch or repository HEAD.
    names = files("--cached")
    required = (*BUILD_FILES, "engines/host/build.sh", "engines/host/CMakeLists.txt",
                "engines/host/cmake/dependencies/flashlink.cmake",
                "engines/host/cmake/dependencies/Boost_Sunshine.cmake")
    if not set(required).issubset(names):
        raise ValueError("Incomplete engine checkout or untracked build scripts")
    # Ignored files can still be compiled or shadow a checked-in include.
    for name in files("--others"):
        path = Path(name)
        if (path.name.lower() == "cmakelists.txt" or path.suffix.lower() in {
                ".h", ".hh", ".hpp", ".hxx", ".in", ".inc", ".ipp", ".c", ".cc", ".cpp", ".cxx",
                ".cmake", ".rc", ".manifest", ".hlsl", ".def"}):
            raise ValueError(f"Untracked engine input: {name}")
    source = hashlib.sha256()
    dependencies = hashlib.sha256()
    for name in sorted(names):
        path = root / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"Missing or linked engine input: {name}")
        entry = name.encode("utf-8") + b"\0" + hashlib.sha256(path.read_bytes()).digest()
        source.update(entry)
        if name.startswith(("engines/host/cmake/dependencies/", "engines/host/third-party/")):
            dependencies.update(entry)
    release = json.loads((root / "release/versions.json").read_text(encoding="utf-8"))["windows"]
    return {"schema": 1, "windows": release, "source_sha256": source.hexdigest(),
            "dependencies_sha256": dependencies.hexdigest(), "options": OPTIONS, "toolchain": versions}


def build_id(recipe):
    return hashlib.sha256(json.dumps(recipe, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def manifest(root, directory, recipe):
    identity = build_id(recipe)
    marker = f"FlashLink-Build-ID={identity}\0".encode("ascii")
    binaries = {}
    for name, role in BINARIES.items():
        data = (directory / name).read_bytes()
        if not data.startswith(b"MZ") or role not in data or marker not in data:
            raise ValueError(f"{name} does not contain the current FlashLink build ID")
        binaries[name] = data
    if (directory / "Sunshine-LICENSE").read_bytes() != (root / "engines/host/LICENSE").read_bytes():
        raise ValueError("Engine license differs from the checked-in license")
    digests = {name: hashlib.sha256(data).hexdigest() for name, data in binaries.items()}
    return {"build_id": identity, "inputs": recipe, "sha256": digests}, binaries


def verify(root, directory):
    """Verify and return the same bytes that will enter the runtime ZIP and MSI."""
    path = directory / MANIFEST
    if not path.is_file():
        raise ValueError(f"Missing {MANIFEST}. Run build-engine.sh first.")
    record = json.loads(path.read_text(encoding="utf-8"))
    try:
        versions = record["inputs"]["toolchain"]
    except (KeyError, TypeError) as error:
        raise ValueError("Invalid engine build record") from error
    # Packaging runs in PowerShell without MSYS2 on PATH. Both binaries carry the
    # digest of the original tool versions plus the freshly recomputed inputs.
    expected, binaries = manifest(root, directory, inputs(root, versions))
    if record != expected:
        raise ValueError("Stale engine build record or changed binaries. Run build-engine.sh again.")
    return expected, binaries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "record", "verify"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    path = args.directory / MANIFEST
    try:
        if args.action == "verify":
            result, _ = verify(ROOT, args.directory)
        else:
            if args.action == "prepare":
                path.unlink(missing_ok=True)
            recipe = inputs(ROOT, toolchain())
            identity = build_id(recipe)
            if args.action == "prepare":
                # Native Windows Python normally emits CRLF. Bash command
                # substitution removes just LF, leaving CR in CMake's build ID.
                print(identity, end="")
                return
            if os.environ.get("FLASHLINK_ENGINE_BUILD_ID") != identity:
                raise ValueError("Engine inputs changed during compilation")
            result, _ = manifest(ROOT, args.directory, recipe)
            path.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(result["build_id"])
    except (OSError, subprocess.CalledProcessError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
