"""Package FlashLink.exe with the verified Windows host engine and runtime assets."""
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

if __package__:
    from . import engine_manifest, runtime_assets, service_runtime
else:
    import engine_manifest
    import runtime_assets
    import service_runtime

ROOT = pathlib.Path(__file__).resolve().parents[2]
ASSETS = pathlib.Path(__file__).resolve().parent / "assets"
DEFAULT_UI_DIR = ROOT / "apps/flashlink_host/build/windows/x64/runner/Release"
UI_MAGIC = b"FLASHLINK-UI-001"
UI_REQUIRED = ("flashlink_host.exe", "flutter_windows.dll", "data/app.so", "data/icudtl.dat",
               "data/flutter_assets/AssetManifest.bin", "msvcp140.dll", "vcruntime140.dll",
               "vcruntime140_1.dll")
ENGINE_MEMBER = "Sunshine/" + runtime_assets.ENGINE
LEGACY_MEMBER = "Sunshine/" + runtime_assets.LEGACY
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


def build_wan_native(build_dir, *, legacy_bridge=True):
    source = ROOT / "tools/wan-probe/native"
    subprocess.run(["cmake", "-S", source, "-B", build_dir, "-DCMAKE_BUILD_TYPE=Release",
                    "-DFLASHLINK_LEGACY_BRIDGE=" + ("ON" if legacy_bridge else "OFF"),
                    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded"], check=True)
    targets = ["ice_lab"]
    if legacy_bridge:
        targets.append("wan_bridge")
    subprocess.run(["cmake", "--build", build_dir, "--config", "Release", "--target", *targets,
                    "--parallel", "4"], check=True)
    bridge = None
    dependencies = ["libjuice", "libplum"]
    patches = ["libplum-session-leases.patch", "libjuice-stun-observer.patch"]
    if legacy_bridge:
        candidates = (build_dir / "Release/wan_bridge.exe", build_dir / "wan_bridge.exe")
        bridge = next((p for p in candidates if p.is_file()), None)
        if bridge is None:
            raise ValueError(f"CMake did not produce the Windows x64 WAN bridge in {build_dir}")
        dependencies.extend(["libdatachannel", "mbedtls", "nlohmann-json", "plog", "usrsctp"])
        patches.append("libdatachannel-stun-observer.patch")
    licenses = [build_dir / "wan-licenses" / f"{name}.txt" for name in dependencies]
    licenses.extend(source / name for name in patches)
    for notice in licenses:
        if not notice.is_file() or not notice.stat().st_size:
            raise ValueError(f"WAN dependency license missing: {notice.name}")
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
    licenses = [build_dir / "player-licenses" / name for name in
                ("moonlight-common-c.txt", "enet.txt", "reedsolomon.txt", "client-core-UPSTREAM.md",
                 "opus.txt", "mbedtls.txt")]
    for notice in licenses:
        if not notice.is_file() or not notice.stat().st_size:
            raise ValueError(f"Windows player dependency license missing: {notice.name}")
    return player, licenses


def runtime_archive(files, *, legacy_bridge=True):
    # No app-local DLLs are needed by these static builds. Refuse additional
    # files rather than automatically trusting anything in the build directory.
    expected = set(runtime_assets.SOURCES)
    if not legacy_bridge:
        expected.remove(runtime_assets.BRIDGE)
    if files.keys() != expected or not all(files.values()):
        raise ValueError("Unexpected or missing Windows runtime member")
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w") as engine:
        for name, data in sorted(files.items()):
            compression = zipfile.ZIP_STORED if name == runtime_assets.MSI else zipfile.ZIP_DEFLATED
            engine.writestr(zipfile.ZipInfo("Sunshine/" + name), data, compression)
    return output.getvalue()


def host_rust_env(target, wan_build):
    env = {**os.environ, "FLASHLINK_ICE_NATIVE_DIR": str(wan_build.resolve(strict=True))}
    if target.endswith("-msvc"):
        # The embedded ICE adapter and libjuice use the same /MT runtime
        # as wan_bridge. Match it for Rust and its native dependencies.
        flag = "-Ctarget-feature=+crt-static"
        if "CARGO_ENCODED_RUSTFLAGS" in env:
            key = "CARGO_ENCODED_RUSTFLAGS"
            env[key] = "\x1f".join(filter(None, (env[key], flag)))
        else:
            env["RUSTFLAGS"] = (env.get("RUSTFLAGS", "") + " " + flag).strip()
    return env


def build_host(verified_engine, target, ui_digest, bridge, player, wan_config, wan_build):
    record, binaries = verified_engine
    exe_hash = record["sha256"]["sunshine.exe"]
    runner_hash = record["sha256"]["sunshinesvc.exe"]
    wan = bridge.read_bytes() if bridge is not None else None
    player_bytes = player.read_bytes()
    player_hash = hashlib.sha256(player_bytes).hexdigest()
    version = record["inputs"]["windows"]
    major, minor, _ = version["version"].split(".")
    runtime_version = f"{major}.{minor}.{version['build']}"
    files = runtime_assets.collect(ROOT, record, binaries, wan, player_bytes)
    service = service_runtime.service_files(files)
    msi = service_runtime.build_msi(service, runtime_version)
    msi_hash = hashlib.sha256(msi).hexdigest()
    files[runtime_assets.MSI] = msi
    archive = runtime_archive(files, legacy_bridge=wan is not None)
    assets = runtime_assets.asset_manifest(files)
    zip_hash = hashlib.sha256(archive).hexdigest()
    env = {**host_rust_env(target, wan_build),
           "FLASHLINK_UI_ZIP_SHA256": ui_digest, "FLASHLINK_ENGINE_EXE_SHA256": exe_hash,
           "FLASHLINK_WAN_BUILD_CONFIG": str(wan_config.resolve(strict=True)),
           "FLASHLINK_PLAYER_EXE_SHA256": player_hash,
           "FLASHLINK_ENGINE_ZIP_SHA256": zip_hash, "FLASHLINK_ENGINE_ZIP_SIZE": str(len(archive))}
    digests = [zip_hash, exe_hash, ui_digest, player_hash, msi_hash, runner_hash]
    if wan is not None:
        env["FLASHLINK_WAN_EXE_SHA256"] = hashlib.sha256(wan).hexdigest()
        digests.append(env["FLASHLINK_WAN_EXE_SHA256"])
    else:
        # Never inherit a previous build's authorization to run a leftover bridge.
        env.pop("FLASHLINK_WAN_EXE_SHA256", None)
    env["FLASHLINK_ENGINE_DLL_MANIFEST"] = "{}"
    env["FLASHLINK_ENGINE_ASSET_MANIFEST"] = assets
    env["FLASHLINK_STREAM_RUNTIME_SHA256"] = msi_hash
    env["FLASHLINK_STREAM_RUNNER_SHA256"] = runner_hash
    env["FLASHLINK_STREAM_RUNTIME_PRODUCT"] = service_runtime.product_code(runtime_version, service)
    features = "native-ice" if wan is not None else "no-legacy-bridge"
    build = subprocess.check_output(
        ["cargo", "build", "--locked", "--release", "--target", target, "-p", "flashlink-host",
         "--features", features, "--message-format=json-render-diagnostics"], cwd=ROOT, env=env, encoding="utf-8")
    executables = {}
    for line in build.splitlines():
        message = json.loads(line)
        if message.get("executable"):
            executables[message["target"]["name"]] = pathlib.Path(message["executable"])
    host = executables["flashlink-host"].read_bytes()
    if assets.encode() not in host:
        raise ValueError("Host does not contain the packaged asset manifest")
    if wan_config.read_bytes() not in host:
        raise ValueError("Host does not contain the selected WAN service configuration")
    if any(digest.encode() not in host for digest in digests):
        raise ValueError("Host does not contain the expected runtime digests")
    launcher = executables["portable-launcher"].read_bytes()
    return archive, host, launcher, runtime_assets.inventory(files, launcher, service)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine-dir", type=pathlib.Path, required=True,
                        help="Output of build-engine.sh. Builds the matching Rust host for distribution.")
    parser.add_argument("--target", default="x86_64-pc-windows-msvc")
    parser.add_argument("--rust-sysroot", type=pathlib.Path)
    parser.add_argument("--llvm-mingw", type=pathlib.Path)
    parser.add_argument("--wan-build", type=pathlib.Path,
                        help="CMake build directory for the Windows x64 WAN components")
    parser.add_argument("--no-legacy-bridge", action="store_true",
                        help="Test package with native ICE for paired QUIC only. Requires --output.")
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
    if args.wan_config and not args.output:
        parser.error("--wan-config requires an explicit --output for the custom package")
    if args.no_legacy_bridge and not args.output:
        parser.error("--no-legacy-bridge requires an explicit --output for the test package")
    if args.wan_build is None:
        args.wan_build = ROOT / "target" / ("wan-ice" if args.no_legacy_bridge else "wan-bridge")
    update_install = args.output is None
    if update_install:
        args.output = ROOT / "dist" / "FlashLink-Windows-x64.zip"
    if args.output.suffix.lower() != ".zip":
        parser.error("--output must name the portable .zip archive")
    try:
        frontend = ui_files(args.ui_dir)
        if args.no_legacy_bridge and any(path.name.lower() == runtime_assets.BRIDGE for path in frontend.values()):
            parser.error("Remove wan_bridge.exe from the Flutter release directory for the test package")
        ui = ui_archive(frontend)
    except ValueError as error:
        parser.error(str(error))
    engine_license = (ROOT / "engines/host/LICENSE").read_bytes()
    try:
        verified_engine = engine_manifest.verify(ROOT, args.engine_dir)
    except (OSError, subprocess.CalledProcessError, ValueError) as error:
        parser.error(str(error))
    bridge, wan_licenses = build_wan_native(args.wan_build, legacy_bridge=not args.no_legacy_bridge)
    player, player_licenses = build_win_player(args.player_build)
    wan_config = args.wan_config or ROOT / "release/wan-service.json"
    runtime, host, legacy_launcher, inventory = build_host(
        verified_engine, args.target, hashlib.sha256(ui).hexdigest(), bridge, player, wan_config, args.wan_build)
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
            out.write(ASSETS/"NOTICE.txt", "NOTICE.txt")
            out.writestr("使用说明.txt", (ASSETS/"使用说明.txt").read_text(encoding="utf-8").replace("\n", "\r\n").encode("utf-8-sig"))
            out.write(ASSETS/"mttvdd/LICENSE", "licenses/MttVDD-LICENSE")
            out.write(ASSETS/"Flutter-LICENSE.txt", "licenses/Flutter-LICENSE.txt")
            out.write(ROOT/"LICENSES/IBM-Plex-OFL-1.1.txt", "licenses/IBM-Plex-OFL-1.1.txt")
            out.writestr("licenses/Sunshine-LICENSE", engine_license)
            out.writestr("licenses/host/windows-runtime.json", inventory)
            for name in ("NOTICE", "UPSTREAM.md", "third-party/moonlight-common-c/LICENSE.txt",
                         "third-party/moonlight-common-c/enet/LICENSE", "third-party/moonlight-common-c/nanors/LICENSE"):
                out.write(ROOT / "engines/host" / name, f"licenses/host/{name}")
            for license_ in wan_licenses:
                out.write(license_, f"licenses/wan/{license_.name}")
            for license_ in player_licenses:
                out.write(license_, f"licenses/player/{license_.name}")
            with zipfile.ZipFile(io.BytesIO(runtime)) as engine:
                for item in engine.infolist():
                    if not item.is_dir():
                        out.writestr(item.filename, engine.read(item))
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
        footer = struct.pack("<QQ16s", len(runtime), len(notices), b"FLASHLINK-PACK-1")
        with application.open("wb") as f:
            f.write(host)
            f.write(runtime)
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
