#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Build a separately signed, standalone Android WAN probe APK with JDK 17 and the Android SDK."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def run(*args, env=None):
    subprocess.run([str(arg) for arg in args], check=True, env=env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, default=os.getenv("ANDROID_HOME") or os.getenv("ANDROID_SDK_ROOT"),
                        required=not (os.getenv("ANDROID_HOME") or os.getenv("ANDROID_SDK_ROOT")))
    parser.add_argument("--ndk", default="28.2.13676358")
    parser.add_argument("--build-tools", default="36.0.0")
    parser.add_argument("--abi", action="append", choices=("arm64-v8a", "x86_64"))
    parser.add_argument("--build-dir", type=Path, default=ROOT / "build/android-probe")
    parser.add_argument("--deps-dir", type=Path, help="Optional checkout cache with pinned mbedtls and libdatachannel directories")
    parser.add_argument("--skip-native-build", action="store_true", help="Use existing <build-dir>/<abi>/wan_probe binaries")
    args = parser.parse_args()
    build = args.build_dir.resolve()
    build.mkdir(parents=True, exist_ok=True)
    sdk = args.sdk.resolve()
    jar = sdk / "platforms/android-36/android.jar"
    tools = sdk / "build-tools" / args.build_tools
    jdk = os.environ.get("JAVA_HOME")
    if not jdk and shutil.which("javac"):
        jdk = str(Path(shutil.which("javac")).resolve().parents[1])
    if not jdk:
        parser.error("Set JAVA_HOME to JDK 17")
    env = dict(os.environ, JAVA_HOME=jdk)
    windows = os.name == "nt"
    exe = ".exe" if windows else ""
    batch = ".bat" if windows else ""
    javac = Path(jdk) / "bin" / ("javac" + exe)
    abis = args.abi or ["arm64-v8a"]
    for abi in abis:
        if args.skip_native_build:
            continue
        cmake = ["cmake", "-S", HERE.parent / "native", "-B", build / abi, "-G", "Ninja",
                 f"-DCMAKE_TOOLCHAIN_FILE={sdk}/ndk/{args.ndk}/build/cmake/android.toolchain.cmake",
                 "-DCMAKE_BUILD_TYPE=Release", f"-DANDROID_ABI={abi}", "-DANDROID_PLATFORM=android-26",
                 "-DANDROID_STL=c++_static", "-DCMAKE_POLICY_VERSION_MINIMUM=3.5"]
        if args.deps_dir:
            for dep in ("mbedtls", "libdatachannel"):
                cmake.append(f"-DFETCHCONTENT_SOURCE_DIR_{dep.upper()}={(args.deps_dir/dep).resolve()}")
        run(*cmake)
        run("cmake", "--build", build / abi, "--target", "wan_probe", "--parallel", "4")

    keystore = build / "android-debug.p12"
    if not keystore.exists():
        run(Path(jdk) / "bin" / ("keytool" + exe), "-genkeypair", "-keystore", keystore,
            "-storepass", "android", "-keypass", "android", "-alias", "wan-probe", "-dname",
            "CN=FlashLink local WAN probe", "-keyalg", "RSA", "-keysize", "2048", "-validity", "3650")
    with tempfile.TemporaryDirectory(dir=build) as tmp:
        out = Path(tmp)
        classes = out / "classes"
        classes.mkdir()
        run(javac, "-encoding", "UTF-8", "--release", "8", "-classpath", jar,
            "-d", classes, *sorted(HERE.glob("src/**/*.java")))
        run(tools / ("d8" + batch), "--lib", jar, "--min-api", "26", "--output", out,
            *sorted(classes.glob("**/*.class")), env=env)
        unsigned = out / "unsigned.apk"
        run(tools / ("aapt2" + exe), "link", "-I", jar, "--manifest", HERE / "AndroidManifest.xml", "-o", unsigned)
        with zipfile.ZipFile(unsigned, "a", compression=zipfile.ZIP_DEFLATED) as archive:
            archive.write(out / "classes.dex", "classes.dex")
            strip_tool, = (sdk / "ndk" / args.ndk / "toolchains/llvm/prebuilt").glob("*/bin/llvm-strip" + exe)
            for abi in abis:
                stripped = out / (abi + ".so")
                run(strip_tool, "--strip-debug", "-o", stripped, build / abi / "wan_probe")
                archive.write(stripped, f"lib/{abi}/libwan_probe.so")
        run(tools / ("zipalign" + exe), "-P", "16", "4", unsigned, out / "aligned.apk")
        apk = build / "FlashLink-WAN-Probe.apk"
        run(tools / ("apksigner" + batch), "sign", "--ks", keystore,
            "--ks-pass", "pass:android", "--out", apk, out / "aligned.apk", env=env)
        run(tools / ("apksigner" + batch), "verify", apk, env=env)
        print(apk)


if __name__ == "__main__":
    main()
