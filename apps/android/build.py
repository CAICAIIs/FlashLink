#!/usr/bin/env python3
"""Build FlashLink for Android from the in-tree player, client core, Rust and Flutter."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile


ANDROID = Path(__file__).resolve().parent
ROOT = ANDROID.parents[1]
PLAYER = ROOT / "engines/android-player"
CLIENT_CORE = ROOT / "engines/client-core"
CORE_NOTICES = {
    "client-core-GPLv3.txt": CLIENT_CORE / "LICENSE.txt",
    "client-core-ENet.txt": CLIENT_CORE / "enet/LICENSE",
    "client-core-ReedSolomon.txt": CLIENT_CORE / "reedsolomon/LICENSE",
    "client-core-UPSTREAM.md": CLIENT_CORE / "UPSTREAM.md",
}
MODULE = ROOT / "apps/flashlink"
ANDROID_TARGETS = {
    "arm64-v8a": ("aarch64-linux-android", "android-arm64", "arm64"),
    "x86_64": ("x86_64-linux-android", "android-x64", "x64"),
}
RELEASE_CERT_SHA256 = "aed857abe3a382a0d61111bc9f69df5edcff7ee1f73027a28d773816c52f6bbf"
PLEX_LICENSE = ROOT / "LICENSES/IBM-Plex-OFL-1.1.txt"
PLAYER_NOTICES = {
    "FlashLink-GPLv3.txt": ROOT / "LICENSE",
    "FlashLink-MIT.txt": ROOT / "LICENSES/FlashLink-MIT.txt",
    PLEX_LICENSE.name: PLEX_LICENSE,
    "Moonlight-GPLv3.txt": PLAYER / "LICENSE.txt",
    "FlashLink-Moonlight.txt": ANDROID / "NOTICE.txt",
    "android-player-UPSTREAM.md": PLAYER / "UPSTREAM.md",
    "android-player-OpenSSL.txt": PLAYER / "licenses/OpenSSL.txt",
    "android-player-Opus.txt": PLAYER / "licenses/Opus.txt",
}
DEFAULT_WAN_CONFIG = ROOT / "release/wan-service.json"


def run(args, cwd, env=None):
    print("+", " ".join(map(str, args)), flush=True)
    subprocess.run(list(map(str, args)), cwd=cwd, env=env, check=True)


def verify_player_libraries(abi):
    # Only prebuilt dependencies are pinned. Player and client-core sources are editable.
    pins = json.loads((PLAYER / "prebuilt.json").read_text(encoding="utf-8"))[abi]
    native = PLAYER / "app/src/main/jni/moonlight-core"
    for name, path in (("libcrypto.a", "openssl"), ("libopus.a", "libopus")):
        library = native / path / abi / name
        if hashlib.sha256(library.read_bytes()).hexdigest() != pins[name]:
            raise ValueError(f"Unexpected {abi} dependency: {library}")


def prepare(output, abi, variant, wan_config=DEFAULT_WAN_CONFIG):
    verify_player_libraries(abi)
    # Keep generated files outside the source sets shared by all checkouts and ABIs.
    work = output / "player" / abi / variant
    assets = work / "generated/assets"
    (assets / "licenses").mkdir(parents=True, exist_ok=True)
    for name, source in {**PLAYER_NOTICES, **CORE_NOTICES}.items():
        shutil.copy2(source, assets / "licenses" / name)
    shutil.copy2(ROOT / "release/update-key.der", assets / "flashlink-update-key.der")
    shutil.copy2(wan_config, assets / "wan-service.json")
    return work


def android_ndk(rust_target):
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    if not sdk:
        raise ValueError("Set ANDROID_HOME to your Android SDK with platforms;android-36 installed.")
    version = os.environ.get("FLASHLINK_NDK_VERSION", "28.2.13676358")
    ndk = Path(sdk) / "ndk" / version
    compiler = f"{rust_target}24-clang" + (".cmd" if os.name == "nt" else "")
    paths = list(ndk.glob(f"toolchains/llvm/prebuilt/*/bin/{compiler}"))
    if len(paths) != 1:
        raise ValueError(f"Cannot locate {compiler} in Android NDK {ndk}.")
    return paths[0], version


def flutter_artifact(repo):
    poms = list(repo.glob("**/flutter_release/1/flutter_release-1.pom"))
    if len(poms) != 1:
        raise ValueError(f"Expected one release AAR POM (version 1) under {repo}.")
    pom = ET.parse(poms[0]).getroot()
    coordinates = ":".join(pom.findtext(f"{{*}}{key}") for key in ("groupId", "artifactId", "version"))
    return coordinates, poms[0].with_suffix(".aar")


def check_native_libraries(apk, abi, legacy_bridge=True):
    required = {"libflutter.so", "libapp.so", "libflashlink_client.so", "libmoonlight-core.so"}
    libraries = {name for name in apk.namelist() if name.startswith("lib/") and name.endswith(".so")}
    if legacy_bridge:
        required.add("libwan_bridge.so")
    elif any(name.endswith("/libwan_bridge.so") for name in libraries):
        raise ValueError("Unexpected libwan_bridge.so in QUIC-only APK")
    missing = {f"lib/{abi}/{name}" for name in required} - libraries
    if missing:
        raise ValueError(f"Incomplete APK. Missing native libraries: {sorted(missing)}")
    other = sorted(name for name in libraries if not name.startswith(f"lib/{abi}/"))
    if other:
        raise ValueError(f"Unexpected ABI in {abi} APK: {other}")


def check_flutter_payload(compiler, aar, apk, abi):
    # Android may strip ELF symbols when packaging. The GNU build ID survives this step.
    readelf = compiler.parent / ("llvm-readelf.exe" if os.name == "nt" else "llvm-readelf")
    with tempfile.TemporaryDirectory() as directory, zipfile.ZipFile(aar) as library:
        before = Path(directory) / "flutter-module.so"
        after = Path(directory) / "packaged-app.so"
        before.write_bytes(library.read(f"jni/{abi}/libapp.so"))
        after.write_bytes(apk.read(f"lib/{abi}/libapp.so"))
        notes = subprocess.check_output([readelf, "--notes", before, after], text=True)
    ids = re.findall(r"Build ID: ([a-fA-F0-9]+)", notes)
    if len(ids) != 2 or ids[0] != ids[1]:
        raise ValueError("The APK does not contain the Dart AOT library from the current Flutter AAR.")
    print(f"Flutter AAR/APK build ID: {ids[0]}")


RES_TABLE_PACKAGE = 0x0200
RES_TABLE_TYPE = 0x0201
BRAND_RESOURCE_TYPES = frozenset({"color", "drawable", "mipmap"})
MOONLIGHT_BRAND_RESOURCES = frozenset({
    "app_icon", "atv_banner", "ic_channel", "ic_launcher", "ic_launcher_background",
    "ic_launcher_foreground", "ic_lime_layer", "ic_pc_scut", "ic_pc_scut_background",
    "ic_pc_scut_foreground", "ouya_icon",
})


def string_pool(table, offset, header):
    """Decode every string of one RES_STRING_POOL_TYPE chunk."""
    count, _styles, flags, start, _styles_start = struct.unpack_from("<IIIII", table, offset + 8)
    strings = []
    for index in range(count):
        position = offset + start + struct.unpack_from("<I", table, offset + header + 4 * index)[0]
        if flags & 0x100:  # UTF-8 strings carry a UTF-16 length prefix first
            position += 1 if table[position] < 0x80 else 2
            length = table[position]
            position += 1
            if length & 0x80:
                length = ((length & 0x7F) << 8) | table[position]
                position += 1
            strings.append(table[position:position + length].decode("utf-8", "replace"))
        else:
            length = struct.unpack_from("<H", table, position)[0]
            position += 2
            if length & 0x8000:
                length = ((length & 0x7FFF) << 16) | struct.unpack_from("<H", table, position)[0]
                position += 2
            strings.append(table[position:position + 2 * length].decode("utf-16-le", "replace"))
    return strings


def entry_positions(table, chunk, header, flags, count, entries):
    """Yield the offset of every present entry in one RES_TABLE_TYPE_TYPE chunk."""
    base = chunk + entries
    if flags & 0x01:  # sparse entries store (entry index, offset in 4 byte units) pairs
        for index in range(count):
            _entry, offset = struct.unpack_from("<HH", table, chunk + header + 4 * index)
            yield base + 4 * offset
    elif flags & 0x02:  # 16 bit offsets in 4 byte units
        for index in range(count):
            (offset,) = struct.unpack_from("<H", table, chunk + header + 2 * index)
            if offset != 0xFFFF:
                yield base + 4 * offset
    else:
        for index in range(count):
            (offset,) = struct.unpack_from("<I", table, chunk + header + 4 * index)
            if offset != 0xFFFFFFFF:
                yield base + offset


def package_resources(table, offset, header, size):
    """Return the entry names of every resource type in one RES_TABLE_PACKAGE_TYPE chunk."""
    # ResTable_package: chunk header, id, a 256 byte UTF-16 name, then the pool offsets.
    type_pool = offset + struct.unpack_from("<I", table, offset + 268)[0]
    key_pool = offset + struct.unpack_from("<I", table, offset + 276)[0]
    types = string_pool(table, type_pool, struct.unpack_from("<H", table, type_pool + 2)[0])
    keys = string_pool(table, key_pool, struct.unpack_from("<H", table, key_pool + 2)[0])
    resources = {}
    chunk = offset + header
    while chunk + 8 <= offset + size:
        kind, chunk_header, chunk_size = struct.unpack_from("<HHI", table, chunk)
        if chunk_size < 8 or chunk + chunk_size > offset + size:
            break
        if kind == RES_TABLE_TYPE:
            type_id, flags, _reserved, count, entries = struct.unpack_from("<BBHII", table, chunk + 8)
            if 0 < type_id <= len(types):
                names = resources.setdefault(types[type_id - 1], set())
                for position in entry_positions(table, chunk, chunk_header, flags, count, entries):
                    first, entry_flags = struct.unpack_from("<HH", table, position)
                    # Compact entries keep the key index where the entry size would be.
                    key = first if entry_flags & 0x0008 else struct.unpack_from("<I", table, position + 4)[0]
                    if key >= len(keys):
                        raise ValueError("Unsupported resources.arsc entry layout")
                    names.add(keys[key])
        chunk += chunk_size
    return resources


def moonlight_brand_resources(table):
    """Return the Moonlight brand resources a resources.arsc table still declares."""
    if len(table) < 12:
        raise ValueError("Truncated resources.arsc table")
    found = set()
    offset = struct.unpack_from("<H", table, 2)[0]
    while offset + 8 <= len(table):
        kind, header, size = struct.unpack_from("<HHI", table, offset)
        if size < 8 or offset + size > len(table):
            break
        if kind == RES_TABLE_PACKAGE:
            for type_name, names in package_resources(table, offset, header, size).items():
                if type_name in BRAND_RESOURCE_TYPES:
                    found |= MOONLIGHT_BRAND_RESOURCES & names
        offset += size
    return found


def copy_apk(source, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as staging:
        ready = Path(staging) / destination.name
        shutil.copy2(source, ready)
        ready.replace(destination)
    print(f"APK: {destination}")


def sign_release(apk, config, destination, official):
    # Gradle only builds the unsigned APK. Pass secrets solely to apksigner
    # so they cannot be persisted in Gradle's task metadata or daemon state.
    credentials = json.loads(config.read_text(encoding="utf-8-sig"))
    fields = ("storeFile", "keyAlias", "storePassword", "keyPassword")
    if not isinstance(credentials, dict) or not all(isinstance(credentials.get(k), str) and credentials[k] for k in fields):
        raise ValueError("Signing config must supply storeFile, keyAlias, storePassword and keyPassword.")
    keystore = (config.parent / credentials["storeFile"]).resolve(strict=True)
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    if not sdk:
        raise ValueError("Set ANDROID_HOME to the Android SDK with Build Tools 36.0.0 installed.")
    signer = Path(sdk) / "build-tools/36.0.0/lib/apksigner.jar"
    java = Path(os.environ["JAVA_HOME"]) / "bin/java" if os.environ.get("JAVA_HOME") else "java"
    command = [str(java), "-jar", str(signer)]
    with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
        signed = Path(tmp) / destination.name
        env = {**os.environ, "FLASHLINK_STORE_PASS": credentials["storePassword"],
               "FLASHLINK_KEY_PASS": credentials["keyPassword"]}
        subprocess.run([*command, "sign", "--ks", keystore, "--ks-key-alias", credentials["keyAlias"],
                        "--ks-pass", "env:FLASHLINK_STORE_PASS", "--key-pass", "env:FLASHLINK_KEY_PASS",
                        "--v4-signing-enabled", "false", "--out", signed, apk], env=env, check=True)
        report = subprocess.check_output([*command, "verify", "--print-certs", signed], text=True)
        signers = re.findall(r"^Signer #\d+ certificate SHA-256 digest: ([0-9a-fA-F]+)$", report, re.M)
        if len(signers) != 1 or (official and signers[0].lower() != RELEASE_CERT_SHA256):
            raise ValueError("Unexpected signing certificate for the release APK.")
        print(f"Verified APK signer SHA-256: {signers[0]}")
        signed.replace(destination)


def build(output, signing_config=None, official=False, abi="arm64-v8a", wan_config=DEFAULT_WAN_CONFIG,
          quic_ice=True, legacy_bridge=True):
    variant = "release" if signing_config else "debug"
    # Isolate generated JNI, licenses and CMake state when switching modes in the same output.
    staging = output if legacy_bridge else output / "no-legacy-bridge"
    work = prepare(staging, abi, variant, wan_config)
    rust_target, flutter_target, suffix_arch = ANDROID_TARGETS[abi]
    compiler, version = android_ndk(rust_target)
    rust_env = os.environ.copy()
    rust_env[f"CARGO_TARGET_{rust_target.upper().replace('-', '_')}_LINKER"] = str(compiler)
    # ring compiles native code for the same ABI and minimum API as the JNI library.
    cc_target = rust_target.replace("-", "_")
    rust_env[f"CC_{cc_target}"] = str(compiler)
    rust_env[f"AR_{cc_target}"] = str(compiler.with_name("llvm-ar.exe" if os.name == "nt" else "llvm-ar"))
    target = output / "cargo"
    cargo = ["cargo", "build", "--locked", "--release", "--target", rust_target,
             "--target-dir", target, "-p", "flashlink-client"]
    libs = work / "generated/jniLibs" / abi
    libs.mkdir(parents=True, exist_ok=True)
    sdk = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])
    toolchain = sdk / "ndk" / version / "build/cmake/android.toolchain.cmake"
    bridge = staging / f"wan-android-{suffix_arch}"
    cmake = ["cmake", "-S", ROOT / "tools/wan-probe/native", "-B", bridge, "-G", "Ninja",
             f"-DFLASHLINK_LEGACY_BRIDGE={'ON' if legacy_bridge else 'OFF'}",
             f"-DCMAKE_TOOLCHAIN_FILE={toolchain}", "-DCMAKE_BUILD_TYPE=Release",
             f"-DANDROID_ABI={abi}", "-DANDROID_PLATFORM=android-24", "-DANDROID_STL=c++_static"]
    deps = os.environ.get("FLASHLINK_WAN_DEPS")
    if deps:
        for dep in (("mbedtls", "libdatachannel") if legacy_bridge else ("libjuice",)):
            source = Path(deps) / dep
            if dep == "libjuice" and not source.is_dir():
                source = Path(deps) / "libdatachannel/deps/libjuice"
            cmake.append(f"-DFETCHCONTENT_SOURCE_DIR_{dep.upper()}={source.resolve()}")
    run(cmake, ROOT)
    if quic_ice:
        run(["cmake", "--build", bridge, "--target", "ice_lab", "--parallel", "4"], ROOT)
        rust_env["FLASHLINK_ICE_NATIVE_DIR"] = str(bridge.resolve())
        cargo.extend(["--features", "native-ice"])
    run(cargo, ROOT, rust_env)
    shutil.copy2(target / rust_target / "release/libflashlink_client.so", libs)
    if legacy_bridge:
        run(["cmake", "--build", bridge, "--target", "wan_bridge", "--parallel", "4"], ROOT)
        shutil.copy2(bridge / "wan_bridge", libs / "libwan_bridge.so")
    notices = bridge / "wan-licenses"
    shutil.copytree(notices, work / "generated/assets/licenses/wan", dirs_exist_ok=True)

    flutter = os.environ.get("FLUTTER_BIN") or shutil.which("flutter")
    if not flutter:
        raise ValueError("Set FLUTTER_BIN to the Flutter 3.38.9 executable or add it to PATH.")
    run([flutter, "build", "aar", "--no-debug", "--no-profile", "--build-number=1",
         f"--target-platform={flutter_target}"], MODULE)
    repo = MODULE / "build/host/outputs/repo"
    artifact, aar = flutter_artifact(repo)
    gradle = PLAYER / ("gradlew.bat" if os.name == "nt" else "gradlew")
    product = json.loads((ROOT / "release/versions.json").read_text(encoding="utf-8"))["android"]
    run([gradle, "--project-cache-dir", work / "gradle-cache", f"-PflashlinkWork={work.as_posix()}",
         f":app:assembleNonRoot{variant.title()}", f"-PflashlinkNdkVersion={version}",
         f"-PflashlinkVersionName={product['version']}", f"-PflashlinkVersionCode={product['build']}", f"-PflashlinkAbi={abi}",
         f"-PflashlinkJavaSrc={ANDROID / 'src/main/java'}", f"-PflashlinkClientCore={CLIENT_CORE.as_posix()}",
         f"-PflashlinkFlutterArtifact={artifact}", f"-PflashlinkFlutterRepo={repo}"], PLAYER)
    suffix = "-unsigned" if signing_config else ""
    apk = work / f"app/outputs/apk/nonRoot/{variant}/app-nonRoot-{variant}{suffix}.apk"
    with zipfile.ZipFile(apk) as package:
        check_native_libraries(package, abi, legacy_bridge)
        if package.read("assets/flashlink-update-key.der") != (ROOT / "release/update-key.der").read_bytes():
            raise ValueError("APK update verification key does not match this release")
        if package.read("assets/wan-service.json") != wan_config.read_bytes():
            raise ValueError("APK WAN service config does not match this release")
        for name, source in {**PLAYER_NOTICES, **CORE_NOTICES}.items():
            if package.read(f"assets/licenses/{name}") != source.read_bytes():
                raise ValueError(f"APK license or source notice mismatch: {name}")
        for notice in notices.iterdir():
            if package.read(f"assets/licenses/wan/{notice.name}") != notice.read_bytes():
                raise ValueError(f"APK WAN license mismatch: {notice.name}")
        if "resources.arsc" not in package.namelist():
            raise ValueError("APK is missing its resource table")
        leftovers = moonlight_brand_resources(package.read("resources.arsc"))
        if leftovers:
            raise ValueError("APK still packages Moonlight brand resources: " + ", ".join(sorted(leftovers)))
        check_flutter_payload(compiler, aar, package, abi)
    mode = "" if legacy_bridge else "-no-legacy-bridge"
    destination = output / f"flashlink-{suffix_arch}-{variant}{mode}.apk"
    if signing_config:
        sign_release(apk, signing_config, destination, official)
    else:
        copy_apk(apk, destination)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    signing = parser.add_mutually_exclusive_group()
    signing.add_argument("--release", action="store_true",
                         help="Build a release APK using FLASHLINK_ANDROID_SIGNING_CONFIG (path to a local JSON file).")
    signing.add_argument("--sign-verification-apk", type=Path, metavar="TEMPLATE.apk",
                         help="Sign a verification APK supplied by a developer portal with the official release key.")
    parser.add_argument("--prepare-only", action="store_true",
                        help="Verify player dependencies and stage assets without compiling.")
    parser.add_argument("--abi", choices=tuple(ANDROID_TARGETS), default="arm64-v8a",
                        help="Build for a phone (default) or an x86_64 development emulator.")
    parser.add_argument("--output", type=Path,
                        help="Use a separate build directory and leave the APK in install/ unchanged.")
    parser.add_argument("--wan-config", type=Path, metavar="FILE",
                        help="Embed a separate coordinator and STUN configuration in an --output build.")
    parser.add_argument("--quic-ice", action=argparse.BooleanOptionalAction, default=True,
                        help="Include the paired QUIC adapter (default).")
    parser.add_argument("--no-legacy-bridge", action="store_true",
                        help="Build a debug APK for paired QUIC without the compatibility bridge.")
    args = parser.parse_args()
    if args.no_legacy_bridge and (args.release or args.sign_verification_apk or not args.quic_ice):
        parser.error("--no-legacy-bridge requires a debug build with --quic-ice.")
    if args.wan_config and not args.output:
        parser.error("--wan-config requires a separate --output directory.")
    wan_config = (args.wan_config or DEFAULT_WAN_CONFIG).resolve(strict=True)
    if args.release and args.abi != "arm64-v8a":
        parser.error("Distributed APKs use arm64-v8a.")
    signing_config = None
    if args.sign_verification_apk and (args.prepare_only or args.output):
        parser.error("--sign-verification-apk writes a signed copy alongside the template; use it on its own.")
    if args.sign_verification_apk or (args.release and not args.prepare_only):
        config_path = os.environ.get("FLASHLINK_ANDROID_SIGNING_CONFIG")
        if not config_path or not Path(config_path).is_file():
            raise ValueError("Set FLASHLINK_ANDROID_SIGNING_CONFIG to your local release signing JSON file.")
        signing_config = Path(config_path).resolve()
    if args.sign_verification_apk:
        template = args.sign_verification_apk.resolve(strict=True)
        if template.suffix.lower() != ".apk" or not zipfile.is_zipfile(template):
            raise ValueError("Select the APK template downloaded from the developer portal.")
        with zipfile.ZipFile(template) as archive:
            if "AndroidManifest.xml" not in archive.namelist():
                raise ValueError("Verification APK is missing AndroidManifest.xml.")
        signed = template.with_name(template.stem + "-signed.apk")
        sign_release(template, signing_config, signed, official=True)
        print(f"Signed verification APK: {signed}")
        return
    output = (args.output or ROOT / "build/android").resolve()
    if args.prepare_only:
        staging = output / "no-legacy-bridge" if args.no_legacy_bridge else output
        work = prepare(staging, args.abi, "release" if args.release else "debug", wan_config)
        print(f"Prepared Android player inputs in {work}")
    else:
        official = args.release and args.output is None
        apk = build(output, signing_config, official, args.abi, wan_config, args.quic_ice,
                    legacy_bridge=not args.no_legacy_bridge)
        if official:
            copy_apk(apk, ROOT / "install/FlashLink-Android-arm64.apk")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
