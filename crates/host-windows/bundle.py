"""Package FlashLink.exe with the verified, offline Sunshine runtime."""
import argparse
from contextlib import ExitStack
import hashlib
import io
import json
import os
import pathlib
import shutil
import subprocess
import struct
import tempfile
import uuid
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
ASSETS = pathlib.Path(__file__).resolve().parent / "assets"
DEFAULT_UI_DIR = ROOT / "apps/flashlink_host/build/windows/x64/runner/Release"
UI_MAGIC = b"FLASHLINK-UI-001"
UI_REQUIRED = ("flashlink_host.exe", "flutter_windows.dll", "data/app.so", "data/icudtl.dat",
               "data/flutter_assets/AssetManifest.bin", "msvcp140.dll", "vcruntime140.dll",
               "vcruntime140_1.dll")
DIGEST = "233008e46f4c0e501a586cbfd6c4fd4a4c0d414a0b5fc7f13c070eb92ec3824b"
ENGINE_COMMIT = "63d35f702ee9e362e43263742981836ec0710384"
ENGINE_PATCH = ROOT / "integrations/sunshine/live-settings.patch"
ENGINE_MEMBER = "Sunshine/FlashLinkStream.exe"
LEGACY_MEMBER = "Sunshine/sunshine.exe"
VDD_DIGESTS = {
    "MttVDD.inf": "550d211fe481e74dfe3f9d724ed78be48b3a9113405965d683d9373e8d672f5d",
    "MttVDD.dll": "c9ca837f57a98fbd43bc416a7f535a95843626e7759eaf85cf0cd7ce334dbb05",
    "mttvdd.cat": "08a0093fc9b2e32b287a6f8a77ca4de0a31830d29fc33d2b13a918dc859468f6",
    "vdd_settings.xml": "edb2501d6d5da17f66d15d4b97a6f4a3f0d8963165ac4a6a6259d95118288020",
}


def ui_files(release_dir):
    """Collect the complete release directory, including app-local VC++ runtimes."""
    release_dir = pathlib.Path(release_dir)
    if not release_dir.is_dir():
        raise ValueError(
            f"Flutter Desktop UI build not found at {release_dir}. Run "
            "`flutter build windows --release` in apps/flashlink_host or pass --ui-dir.")
    missing = []
    for name in UI_REQUIRED:
        path = release_dir / name
        if not path.is_file() or not path.stat().st_size:
            missing.append(name)
    if missing:
        raise ValueError(
            f"Flutter Desktop UI build is incomplete at {release_dir}: missing {', '.join(missing)}")
    files = {}
    for path in sorted(release_dir.rglob("*")):
        relative = path.relative_to(release_dir)
        if path.is_symlink():
            raise ValueError(f"The Flutter Desktop UI build contains a symbolic link: {relative}")
        if path.is_file():
            files[relative.as_posix()] = path
    return files


def ui_archive(files):
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w") as archive:
        for name, path in sorted(files.items()):
            # File contents determine the cache key across machines and rebuilds.
            archive.writestr(zipfile.ZipInfo(name), path.read_bytes(), zipfile.ZIP_DEFLATED)
    return output.getvalue()


def embed_ui(host, archive):
    """Both Windows distributions contain the same self-contained GUI host."""
    if UI_MAGIC not in host:
        raise ValueError("The supplied host cannot load the Flutter UI; rebuild flashlink-host.")
    footer = struct.pack("<32sQ16s", hashlib.sha256(archive).digest(), len(archive), UI_MAGIC)
    return host + archive + footer


def runtime_libraries(archive):
    """Pin the DLLs from the final engine archive directly into the matching host."""
    libraries = {}
    with zipfile.ZipFile(io.BytesIO(archive)) as engine:
        for item in engine.infolist():
            if not item.filename.lower().endswith(".dll"):
                continue
            parts = item.filename.split("/")
            if (parts[0] != "Sunshine" or len(parts) < 2
                    or any(not part or part in (".", "..") or "\\" in part or ":" in part for part in parts)):
                raise ValueError(f"Unexpected engine DLL path: {item.filename}")
            relative = "/".join(parts[1:])
            if relative.casefold() in libraries:
                raise ValueError(f"Duplicate Windows engine DLL: {relative}")
            libraries[relative.casefold()] = hashlib.sha256(engine.read(item)).hexdigest()
    if "zlib1.dll" not in libraries:
        raise ValueError("Engine archive is missing zlib1.dll")
    return json.dumps(libraries, sort_keys=True, separators=(",", ":"))


def build_wan_bridge(build_dir):
    source = ROOT / "tools/wan-probe/native"
    subprocess.run(["cmake", "-S", source, "-B", build_dir, "-DCMAKE_BUILD_TYPE=Release",
                    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded"], check=True)
    subprocess.run(["cmake", "--build", build_dir, "--config", "Release", "--target", "wan_bridge",
                    "--parallel", "4"], check=True)
    candidates = (build_dir / "Release/wan_bridge.exe", build_dir / "wan_bridge.exe")
    bridge = next((p for p in candidates if p.is_file()), None)
    if bridge is None:
        raise ValueError(f"CMake did not produce the Windows x64 WAN bridge in {build_dir}")
    licenses = [build_dir / "wan-licenses" / f"{name}.txt" for name in
                 ("libdatachannel", "libjuice", "libplum", "mbedtls", "nlohmann-json", "plog", "usrsctp")]
    licenses.extend(source / name for name in ("libplum-session-leases.patch",
                    "libdatachannel-stun-observer.patch", "libjuice-stun-observer.patch"))
    for notice in licenses:
        if not notice.is_file() or not notice.stat().st_size:
            raise ValueError(f"WAN bridge dependency license missing: {notice.name}")
    return bridge, licenses


def build_win_player(build_dir):
    source = ROOT / "tools/win-player"
    subprocess.run(["cmake", "-S", source, "-B", build_dir, "-DCMAKE_BUILD_TYPE=Release",
                    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded"], check=True)
    subprocess.run(["cmake", "--build", build_dir, "--config", "Release", "--target", "flashlink-player",
                    "--parallel", "4"], check=True)
    candidates = (build_dir / "Release/flashlink-player.exe", build_dir / "flashlink-player.exe")
    player = next((p for p in candidates if p.is_file()), None)
    if player is None:
        raise ValueError(f"CMake did not produce the Windows x64 player in {build_dir}")
    licenses = [build_dir / "player-licenses" / f"{name}.txt" for name in
                ("moonlight-common-c", "opus", "mbedtls")]
    licenses.extend(source / name for name in ("moonlight-common-c-port-offset.patch",
                                               "moonlight-common-c-rtsp-length.patch"))
    for notice in licenses:
        if not notice.is_file() or not notice.stat().st_size:
            raise ValueError(f"Windows player dependency license missing: {notice.name}")
    return player, licenses


def build_patched_host(original, engine_dir, target, ui_digest, bridge, player, wan_config):
    # Keep the pinned runtime assets and replace only the executable. The build
    # script records exactly which source revision and patch produced it.
    binary = (engine_dir / "sunshine.exe").read_bytes()
    runner = (engine_dir / "sunshinesvc.exe").read_bytes()
    runner_hash = hashlib.sha256(runner).hexdigest()
    exe_hash = hashlib.sha256(binary).hexdigest()
    patch_hash = hashlib.sha256(ENGINE_PATCH.read_bytes().replace(b"\r\n", b"\n")).hexdigest()
    if (engine_dir / "flashlink-engine.txt").read_text().split() != [ENGINE_COMMIT, patch_hash, exe_hash, runner_hash]:
        raise ValueError("Sunshine build does not match the current FlashLink patch. Rebuild the engine.")
    output = io.BytesIO()
    wan = bridge.read_bytes()
    wan_hash = hashlib.sha256(wan).hexdigest()
    player_bytes = player.read_bytes()
    player_hash = hashlib.sha256(player_bytes).hexdigest()
    with zipfile.ZipFile(io.BytesIO(original)) as base, zipfile.ZipFile(output, "w") as engine:
        original_exe = base.getinfo(LEGACY_MEMBER)
        for item in base.infolist():
            if item.filename == LEGACY_MEMBER:
                engine.writestr(zipfile.ZipInfo(ENGINE_MEMBER, item.date_time), binary, item.compress_type)
            elif item.filename == "Sunshine/tools/sunshinesvc.exe":
                engine.writestr(item, runner)
            else:
                engine.writestr(item, base.read(item))
        info = zipfile.ZipInfo("Sunshine/flashlink-live-settings.patch", original_exe.date_time)
        engine.writestr(info, ENGINE_PATCH.read_bytes().replace(b"\r\n", b"\n"), zipfile.ZIP_DEFLATED)
        engine.writestr(zipfile.ZipInfo("Sunshine/wan_bridge.exe", original_exe.date_time), wan, zipfile.ZIP_DEFLATED)
        engine.writestr(zipfile.ZipInfo("Sunshine/flashlink-player.exe", original_exe.date_time),
                        player_bytes, zipfile.ZIP_DEFLATED)
    version = json.loads((ROOT / "release/versions.json").read_text(encoding="utf-8"))["windows"]
    major, minor, _ = version["version"].split(".")
    from service_runtime import build_msi, product_code, service_files
    runtime_version = f"{major}.{minor}.{version['build']}"
    runtime_archive = output.getvalue()
    msi = build_msi(runtime_archive, runtime_version)
    msi_hash = hashlib.sha256(msi).hexdigest()
    with zipfile.ZipFile(output, "a") as engine:
        info = zipfile.ZipInfo("Sunshine/tools/flashlink-stream-runtime.msi", original_exe.date_time)
        engine.writestr(info, msi, zipfile.ZIP_STORED)
    archive = output.getvalue()
    dll_manifest = runtime_libraries(archive)
    zip_hash = hashlib.sha256(archive).hexdigest()
    env = {**os.environ, "FLASHLINK_UI_ZIP_SHA256": ui_digest, "FLASHLINK_ENGINE_EXE_SHA256": exe_hash,
           "FLASHLINK_WAN_BUILD_CONFIG": str(wan_config.resolve(strict=True)),
           "FLASHLINK_WAN_EXE_SHA256": wan_hash,
           "FLASHLINK_PLAYER_EXE_SHA256": player_hash,
           "FLASHLINK_ENGINE_ZIP_SHA256": zip_hash, "FLASHLINK_ENGINE_ZIP_SIZE": str(len(archive))}
    env["FLASHLINK_ENGINE_DLL_MANIFEST"] = dll_manifest
    env["FLASHLINK_STREAM_RUNTIME_SHA256"] = msi_hash
    env["FLASHLINK_STREAM_RUNNER_SHA256"] = runner_hash
    env["FLASHLINK_STREAM_RUNTIME_PRODUCT"] = product_code(runtime_version, service_files(runtime_archive))
    build = subprocess.check_output(
        ["cargo", "build", "--locked", "--release", "--target", target, "-p", "flashlink-host",
         "--message-format=json-render-diagnostics"], cwd=ROOT, env=env, encoding="utf-8")
    executables = {}
    for line in build.splitlines():
        message = json.loads(line)
        if message.get("executable"):
            executables[message["target"]["name"]] = pathlib.Path(message["executable"])
    host = executables["flashlink-host"].read_bytes()
    if dll_manifest.encode() not in host:
        raise ValueError("Host does not contain the packaged DLL manifest")
    if wan_config.read_bytes() not in host:
        raise ValueError("Host does not contain the selected WAN service configuration")
    if any(digest.encode() not in host for digest in (zip_hash, exe_hash, ui_digest, wan_hash, player_hash, msi_hash, runner_hash)):
        raise ValueError("Host does not contain the expected runtime digests")
    return archive, host, executables["portable-launcher"].read_bytes()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--engine-dir", type=pathlib.Path,
                      help="Output of build-sunshine.sh. Builds the matching Rust host for distribution.")
    mode.add_argument("--exe", type=pathlib.Path, help="Existing host for the original, unmodified upstream runtime.")
    parser.add_argument("--sunshine-zip", type=pathlib.Path, required=True)
    parser.add_argument("--sunshine-license", type=pathlib.Path, required=True)
    parser.add_argument("--target", default="x86_64-pc-windows-msvc")
    parser.add_argument("--rust-sysroot", type=pathlib.Path)
    parser.add_argument("--llvm-mingw", type=pathlib.Path)
    parser.add_argument("--wan-build", type=pathlib.Path, default=ROOT / "target/wan-bridge",
                        help="CMake build directory for the Windows x64 WAN bridge")
    parser.add_argument("--player-build", type=pathlib.Path, default=ROOT / "target/win-player-build",
                        help="CMake build directory for the Windows x64 streaming player")
    parser.add_argument("--wan-config", type=pathlib.Path,
                        help="WAN service JSON to embed (default: release/wan-service.json)")
    parser.add_argument("--ui-dir", type=pathlib.Path, default=DEFAULT_UI_DIR,
                        help="Flutter Desktop Release directory embedded in both downloads "
                             f"(default: {DEFAULT_UI_DIR.relative_to(ROOT)})")
    parser.add_argument("--output", type=pathlib.Path,
                        help="Write a separate EXE/ZIP pair here. By default update dist/ and install/.")
    args = parser.parse_args()
    if args.wan_config and not args.engine_dir:
        parser.error("An already built --exe cannot embed a different --wan-config")
    if args.wan_config and not args.output:
        parser.error("--wan-config requires an explicit --output for the custom package")
    update_install = args.output is None
    if update_install:
        args.output = ROOT / "dist" / "FlashLink-Windows-x64.zip"
    if args.output.suffix.lower() != ".zip":
        parser.error("--output must name the portable .zip archive")
    try:
        ui = ui_archive(ui_files(args.ui_dir))
    except ValueError as error:
        parser.error(str(error))
    original = args.sunshine_zip.read_bytes()
    if hashlib.sha256(original).hexdigest() != DIGEST:
        parser.error("Sunshine ZIP digest differs from the pinned upstream release")
    legacy_launcher = None
    wan_licenses = []
    player_licenses = []
    if args.engine_dir:
        bridge, wan_licenses = build_wan_bridge(args.wan_build)
        player, player_licenses = build_win_player(args.player_build)
        wan_config = args.wan_config or ROOT / "release/wan-service.json"
        original, host, legacy_launcher = build_patched_host(
            original, args.engine_dir, args.target, hashlib.sha256(ui).hexdigest(),
            bridge, player, wan_config)
    else:
        host = args.exe.read_bytes()
        if DIGEST.encode() not in host:
            parser.error("--exe expects a host built for the unmodified upstream runtime")
    host = embed_ui(host, ui)
    for name, digest in VDD_DIGESTS.items():
        component = (ASSETS / "mttvdd" / name).read_bytes()
        if hashlib.sha256(component).hexdigest() != digest:
            parser.error(f"Virtual display component {name} differs from release 25.7.23")
        if component not in host:
            parser.error(f"FlashLink.exe is missing the bundled virtual display component {name}")
    sysroot = args.rust_sysroot or pathlib.Path(subprocess.check_output(
        ["rustc", "--print", "sysroot"], encoding="utf-8").strip())
    rust = sysroot/"share"/"doc"/"rust"
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", args.target],
        cwd=ROOT, encoding="utf-8"))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as temp:
        archive = pathlib.Path(temp)/args.output.name
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, strict_timestamps=False) as out:
            out.writestr("FlashLink.exe", host)
            out.write(ROOT/"LICENSE", "LICENSE")
            out.write(ROOT/"LICENSES/FlashLink-MIT.txt", "licenses/FlashLink-MIT.txt")
            notice = (ASSETS/"NOTICE.txt").read_text(encoding="utf-8")
            if args.engine_dir:
                notice += ("\nFlashLink rebuilt Sunshine from the above source with the modifications in "
                           "Sunshine/flashlink-live-settings.patch. Build instructions and corresponding patch "
                           "are also available in the FlashLink repository at the revision of this package.\n")
            out.writestr("NOTICE.txt", notice)
            out.writestr("使用说明.txt", (ASSETS/"使用说明.txt").read_text(encoding="utf-8").replace("\n", "\r\n").encode("utf-8-sig"))
            out.write(ASSETS/"mttvdd/LICENSE", "licenses/MttVDD-LICENSE")
            out.write(ASSETS/"Flutter-LICENSE.txt", "licenses/Flutter-LICENSE.txt")
            out.write(ROOT/"LICENSES/IBM-Plex-OFL-1.1.txt", "licenses/IBM-Plex-OFL-1.1.txt")
            out.write(args.sunshine_license, "licenses/Sunshine-LICENSE")
            for license_ in wan_licenses:
                out.write(license_, f"licenses/wan/{license_.name}")
            for license_ in player_licenses:
                out.write(license_, f"licenses/player/{license_.name}")
            with zipfile.ZipFile(io.BytesIO(original)) as engine:
                for item in engine.infolist():
                    if not item.is_dir():
                        out.writestr(item.filename, engine.read(item))
            if legacy_launcher is not None:
                out.writestr(LEGACY_MEMBER, legacy_launcher)
            for license_ in sorted((rust/"licenses").glob("*.txt")):
                out.write(license_, f"licenses/rust/{license_.name}")
            if (rust/"COPYRIGHT-library.html").exists():
                out.write(rust/"COPYRIGHT-library.html", "licenses/Rust-Std-COPYRIGHT-library.html")
            if args.llvm_mingw:
                out.write(args.llvm_mingw/"LICENSE.TXT", "licenses/LLVM-MinGW-LICENSE.TXT")
                for notice in sorted((args.llvm_mingw/"x86_64-w64-mingw32/share/mingw32").glob("COPYING*")):
                    out.write(notice, f"licenses/mingw32/{notice.name}")
            summaries = []
            for pkg in metadata["packages"]:
                if not pkg["source"]:
                    continue
                label = f"{pkg['name']}-{pkg['version']}"
                source = pathlib.Path(pkg["manifest_path"]).parent
                summaries.append(f"{label}  {pkg['license'] or ''}  {pkg['repository'] or ''}")
                for notice in sorted(source.iterdir()):
                    if notice.is_file() and notice.name.upper().startswith(("LICENSE","COPYING","NOTICE")):
                        out.write(notice, f"licenses/crates/{label}/{notice.name}")
            out.writestr("licenses/Rust-dependencies.txt", "\n".join(sorted(summaries)) + "\n")
            owned = sorted(item.filename for item in out.infolist() if not item.is_dir())
            out.writestr("package-files.json", json.dumps(owned, ensure_ascii=False).encode("utf-8"))
        single = args.output.with_suffix(".exe")
        application = pathlib.Path(temp)/single.name
        with zipfile.ZipFile(archive) as out:
            bad_entry = out.testzip()
            if bad_entry:
                raise OSError(f"CRC verification failed for {bad_entry}")
            sections = ["FlashLink 的使用说明和开源许可证", out.read("使用说明.txt").decode("utf-8-sig")]
            for entry in out.namelist():
                if entry in {"NOTICE.txt","LICENSE"} or entry.startswith("licenses/"):
                    sections.extend([entry, out.read(entry).decode("utf-8", errors="replace")])
            notices = "\n\n".join(sections).encode("utf-8-sig")
        if len(notices) > 16 * 1024**2:
            raise ValueError("Bundled notices exceed the host's 16 MiB limit")
        footer = struct.pack("<QQ16s", len(original), len(notices), b"FLASHLINK-PACK-1")
        with application.open("wb") as f:
            f.write(host)
            f.write(original)
            f.write(notices)
            f.write(footer)
        directories = [args.output.parent]
        if update_install:
            install = ROOT / "install"
            install.mkdir(exist_ok=True)
            directories.append(install)
        # A rename on Windows retains the source DACL. Create the files directly
        # in each publication directory so they inherit its reader permissions.
        with ExitStack() as cleanup:
            staged = []
            for directory in directories:
                for package in (application, archive):
                    pending = directory / f".{package.name}.{uuid.uuid4().hex}.tmp"
                    with pending.open("xb") as writer:
                        cleanup.callback(pending.unlink, missing_ok=True)
                        with package.open("rb") as reader:
                            shutil.copyfileobj(reader, writer, 1024 * 1024)
                    staged.append((pending, directory / package.name))
            for pending, destination in staged:
                pending.replace(destination)
        if update_install:
            print(f"Test downloads: {install / single.name}, {install / archive.name}")
        print(single, single.stat().st_size, hashlib.sha256(single.read_bytes()).hexdigest())
    print(args.output, args.output.stat().st_size, hashlib.sha256(args.output.read_bytes()).hexdigest())


if __name__ == "__main__":
    main()
