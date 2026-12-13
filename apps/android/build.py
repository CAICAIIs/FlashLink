#!/usr/bin/env python3
"""Build the arm64 Android app with Flutter, the Rust session manager and Moonlight."""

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
PIN = "1b1b100e63e8ffcf1496e324ff7b57ee9f2db2a9"
CLIENT_CORE = ROOT / "engines/client-core"
CORE_NOTICES = {
    "client-core-GPLv3.txt": CLIENT_CORE / "LICENSE.txt",
    "client-core-ENet.txt": CLIENT_CORE / "enet/LICENSE",
    "client-core-ReedSolomon.txt": CLIENT_CORE / "reedsolomon/LICENSE",
    "client-core-UPSTREAM.md": CLIENT_CORE / "UPSTREAM.md",
}
ORIGIN = "https://github.com/moonlight-stream/moonlight-android.git"
MODULE = ROOT / "apps/flashlink"
ANDROID_TARGETS = {
    "arm64-v8a": ("aarch64-linux-android", "android-arm64", "arm64"),
    "x86_64": ("x86_64-linux-android", "android-x64", "x64"),
}
RELEASE_CERT_SHA256 = "aed857abe3a382a0d61111bc9f69df5edcff7ee1f73027a28d773816c52f6bbf"
PLEX_LICENSE = ROOT / "LICENSES/IBM-Plex-OFL-1.1.txt"
DEFAULT_WAN_CONFIG = ROOT / "release/wan-service.json"


def run(args, cwd, env=None):
    print("+", " ".join(map(str, args)), flush=True)
    subprocess.run(list(map(str, args)), cwd=cwd, env=env, check=True)


def check_revision(host):
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=host, text=True).strip()
    if revision != PIN:
        raise ValueError(f"Unexpected Moonlight revision {revision}; expected {PIN}.")


def apply_patch(host, patch, *options):
    # Git for Windows can check patch files out as CRLF. A blank context line
    # must end in LF for "git apply" to recognize the next hunk.
    subprocess.run(["git", "apply", *options, "-"], cwd=host, input=patch, check=True)


def verify_patches(host, *patches):
    # Later integration patches can refine code added by an earlier one. Compare
    # the cached source to the complete ordered patch series in a temporary index.
    with tempfile.TemporaryDirectory() as tmp:
        env = {**os.environ, "GIT_INDEX_FILE": str(Path(tmp) / "index")}
        subprocess.run(["git", "read-tree", "HEAD"], cwd=host, env=env, check=True)
        for patch in patches:
            subprocess.run(["git", "apply", "--cached", "-"], cwd=host, env=env, input=patch, check=True)
        paths = subprocess.check_output(["git", "diff", "--cached", "--name-only", "-z"],
                                        cwd=host, env=env).decode().split("\0")
        subprocess.run(["git", "diff", "--exit-code", "--quiet", "--", *filter(None, paths)],
                       cwd=host, env=env, check=True)


def prepare(output, origin, wan_config=DEFAULT_WAN_CONFIG):
    # Only the Android shell is cached. ndk-build reads the shared core in place.
    android_patch, bridge_patch = [
        (ANDROID / name).read_bytes().replace(b"\r\n", b"\n") for name in
        ("moonlight-v12.1.patch", "moonlight-live-settings.patch")]
    suffix = hashlib.sha256(android_patch + bridge_patch).hexdigest()[:16]
    host = output / f"moonlight-{PIN[:8]}-{suffix}"
    output.mkdir(parents=True, exist_ok=True)
    if host.exists():
        if not (host / ".git/flashlink-generated").is_file():
            raise ValueError(f"Unmanaged source directory: {host}. Choose another --output.")
        check_revision(host)
        verify_patches(host, android_patch, bridge_patch)
    else:
        with tempfile.TemporaryDirectory(dir=output) as tmp:
            checkout = Path(tmp) / "moonlight"
            run(["git", "clone", "--depth", "1", "--branch", "v12.1", origin, checkout], ROOT)
            check_revision(checkout)
            apply_patch(checkout, android_patch)
            apply_patch(checkout, bridge_patch)
            (checkout / ".git/flashlink-generated").touch()
            checkout.rename(host)
    assets = host / "app/src/main/assets/licenses"
    assets.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / "LICENSE", assets / "FlashLink-GPLv3.txt")
    shutil.copy2(ROOT / "LICENSES/FlashLink-MIT.txt", assets)
    shutil.copy2(PLEX_LICENSE, assets)
    shutil.copy2(host / "LICENSE.txt", assets / "Moonlight-GPLv3.txt")
    shutil.copy2(ANDROID / "NOTICE.txt", assets / "FlashLink-Moonlight.txt")
    for name, source in CORE_NOTICES.items():
        shutil.copy2(source, assets / name)
    shutil.copy2(ROOT / "release/update-key.der", assets.parent / "flashlink-update-key.der")
    shutil.copy2(wan_config, assets.parent / "wan-service.json")
    return host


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


def build(output, host, signing_config=None, official=False, abi="arm64-v8a", wan_config=DEFAULT_WAN_CONFIG):
    rust_target, flutter_target, suffix_arch = ANDROID_TARGETS[abi]
    compiler, version = android_ndk(rust_target)
    rust_env = os.environ.copy()
    rust_env[f"CARGO_TARGET_{rust_target.upper().replace('-', '_')}_LINKER"] = str(compiler)
    target = output / "cargo"
    run(["cargo", "build", "--locked", "--release", "--target", rust_target,
         "--target-dir", target, "-p", "flashlink-client"], ROOT, rust_env)
    libs = host / "app/src/main/jniLibs" / abi
    libs.mkdir(parents=True, exist_ok=True)
    shutil.copy2(target / rust_target / "release/libflashlink_client.so", libs)
    sdk = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])
    toolchain = sdk / "ndk" / version / "build/cmake/android.toolchain.cmake"
    bridge = output / f"wan-android-{suffix_arch}"
    cmake = ["cmake", "-S", ROOT / "tools/wan-probe/native", "-B", bridge, "-G", "Ninja",
             f"-DCMAKE_TOOLCHAIN_FILE={toolchain}", "-DCMAKE_BUILD_TYPE=Release",
             f"-DANDROID_ABI={abi}", "-DANDROID_PLATFORM=android-24", "-DANDROID_STL=c++_static"]
    deps = os.environ.get("FLASHLINK_WAN_DEPS")
    if deps:
        for dep in ("mbedtls", "libdatachannel"):
            cmake.append(f"-DFETCHCONTENT_SOURCE_DIR_{dep.upper()}={(Path(deps) / dep).resolve()}")
    run(cmake, ROOT)
    run(["cmake", "--build", bridge, "--target", "wan_bridge", "--parallel", "4"], ROOT)
    shutil.copy2(bridge / "wan_bridge", libs / "libwan_bridge.so")
    notices = bridge / "wan-licenses"
    shutil.copytree(notices, host / "app/src/main/assets/licenses/wan", dirs_exist_ok=True)

    flutter = os.environ.get("FLUTTER_BIN") or shutil.which("flutter")
    if not flutter:
        raise ValueError("Set FLUTTER_BIN to the Flutter 3.38.9 executable or add it to PATH.")
    run([flutter, "build", "aar", "--no-debug", "--no-profile", "--build-number=1",
         f"--target-platform={flutter_target}"], MODULE)
    repo = MODULE / "build/host/outputs/repo"
    artifact, aar = flutter_artifact(repo)
    gradle = host / ("gradlew.bat" if os.name == "nt" else "gradlew")
    variant = "release" if signing_config else "debug"
    product = json.loads((ROOT / "release/versions.json").read_text(encoding="utf-8"))["android"]
    run([gradle, f":app:assembleNonRoot{variant.title()}", f"-PflashlinkNdkVersion={version}",
         f"-PflashlinkVersionName={product['version']}", f"-PflashlinkVersionCode={product['build']}", f"-PflashlinkAbi={abi}",
         f"-PflashlinkJavaSrc={ANDROID / 'src/main/java'}", f"-PflashlinkClientCore={CLIENT_CORE.as_posix()}",
         f"-PflashlinkFlutterArtifact={artifact}", f"-PflashlinkFlutterRepo={repo}"], host)
    suffix = "-unsigned" if signing_config else ""
    apk = host / f"app/build/outputs/apk/nonRoot/{variant}/app-nonRoot-{variant}{suffix}.apk"
    with zipfile.ZipFile(apk) as package:
        required = {"libflutter.so", "libapp.so", "libflashlink_client.so", "libmoonlight-core.so", "libwan_bridge.so"}
        missing = [name for name in required if f"lib/{abi}/{name}" not in package.namelist()]
        if missing:
            raise ValueError("Incomplete APK. Missing native libraries: " + ", ".join(missing))
        if package.read("assets/flashlink-update-key.der") != (ROOT / "release/update-key.der").read_bytes():
            raise ValueError("APK update verification key does not match this release")
        if package.read("assets/wan-service.json") != wan_config.read_bytes():
            raise ValueError("APK WAN service config does not match this release")
        for name, source in CORE_NOTICES.items():
            if package.read(f"assets/licenses/{name}") != source.read_bytes():
                raise ValueError(f"APK client core notice mismatch: {name}")
        for notice in notices.glob("*.txt"):
            if package.read(f"assets/licenses/wan/{notice.name}") != notice.read_bytes():
                raise ValueError(f"APK WAN license mismatch: {notice.name}")
        font_notice = f"assets/licenses/{PLEX_LICENSE.name}"
        if font_notice not in package.namelist() or package.read(font_notice) != PLEX_LICENSE.read_bytes():
            raise ValueError("APK is missing the complete IBM Plex copyright and font license")
        if "resources.arsc" not in package.namelist():
            raise ValueError("APK is missing its resource table")
        leftovers = moonlight_brand_resources(package.read("resources.arsc"))
        if leftovers:
            raise ValueError("APK still packages Moonlight brand resources: " + ", ".join(sorted(leftovers)))
        check_flutter_payload(compiler, aar, package, abi)
    destination = output / f"flashlink-{suffix_arch}-{variant}.apk"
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
                        help="Apply and verify integration against the pinned host; skip compilation.")
    parser.add_argument("--upstream", default=ORIGIN,
                        help="Clone source (may be a local Moonlight git mirror containing tag v12.1).")
    parser.add_argument("--abi", choices=tuple(ANDROID_TARGETS), default="arm64-v8a",
                        help="Build for a phone (default) or an x86_64 development emulator.")
    parser.add_argument("--output", type=Path,
                        help="Use a separate build directory and leave the APK in install/ unchanged.")
    parser.add_argument("--wan-config", type=Path, metavar="FILE",
                        help="Embed a separate coordinator and STUN configuration in an --output build.")
    args = parser.parse_args()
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
    host = prepare(output, args.upstream, wan_config)
    if args.prepare_only:
        print(f"Patched Moonlight {PIN} in {host}")
    else:
        official = args.release and args.output is None
        apk = build(output, host, signing_config, official, args.abi, wan_config)
        if official:
            copy_apk(apk, ROOT / "install/FlashLink-Android-arm64.apk")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
