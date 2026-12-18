# SPDX-License-Identifier: GPL-3.0-only
"""Probe TLS 1.3 signing using the debug app's pairing provider and AndroidKeyStore.

Requires JDK 17, ANDROID_HOME, SDK 36, build-tools 35.0.0 and a disposable emulator.
Build the debug app first with python apps/android/build.py --abi x86_64 --output build/wan.
Then run python apps/android/test_quic_signer.py emulator-5554 build/wan
"""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile

TARGET = "dev.flashlink.demo.debug"
PACKAGE = "dev.flashlink.test.quicidentity"
RUNNER = "com.limelight.FlashLinkQuicIdentityTest"


@contextmanager
def installed_probe(parser, args, package, runner):
    if not re.fullmatch(r"emulator-[0-9]+", args.emulator):
        parser.error("Choose a disposable emulator.")
    sdk = Path(os.environ["ANDROID_HOME"])
    jar = sdk / "platforms/android-36/android.jar"
    tools = sdk / "build-tools/35.0.0"
    key = Path.home() / ".android/debug.keystore"
    adb = [sdk / "platform-tools" / ("adb.exe" if os.name == "nt" else "adb"), "-s", args.emulator]

    abi = subprocess.check_output([*adb, "shell", "getprop", "ro.product.cpu.abi"], text=True).strip()
    if abi not in ("x86_64", "arm64-v8a"):
        parser.error("Choose an x86_64 or arm64-v8a emulator.")
    player = args.output.resolve() / "player" / abi / "debug/app"
    app = player / "outputs/apk/nonRoot/debug/app-nonRoot-debug.apk"
    classes = player / "intermediates/javac/nonRootDebug/compileNonRootDebugJavaWithJavac/classes"
    if not app.is_file() or not classes.is_dir():
        parser.error(f"Expected a {abi} nonRoot debug build in {player}.")

    def tool(name):
        if os.name == "nt":
            name += ".bat" if name in ("apksigner", "d8") else ".exe"
        return tools / name

    def run(*cmd):
        subprocess.run(cmd, check=True)

    installed = subprocess.check_output([*adb, "shell", "pm", "list", "packages"], text=True).splitlines()
    if any(f"package:{name}" in installed for name in (TARGET, package)):
        parser.error("Test app or runner already installed. Choose a fresh emulator.")

    with tempfile.TemporaryDirectory() as folder:
        tmp = Path(folder)
        manifest = tmp / "AndroidManifest.xml"
        manifest.write_text(f'''<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="{package}">
            <uses-sdk android:minSdkVersion="24" android:targetSdkVersion="34"/>
            <instrumentation android:name="{runner}" android:targetPackage="{TARGET}"/>
            <application android:label="FlashLink QUIC probe"/>
            </manifest>''', encoding="utf-8")
        source = Path(__file__).parent / "src/androidTest/java" / (runner.replace(".", "/") + ".java")
        output = tmp / "classes"
        output.mkdir()
        run("javac", "--release", "11", "-encoding", "UTF-8", "-cp", f"{jar}{os.pathsep}{classes}",
            "-d", output, source)
        test_jar, apk = tmp / "test.jar", tmp / "test.apk"
        run("jar", "cf", test_jar, "-C", output, ".")
        run(tool("d8"), "--min-api", "24", "--lib", jar, "--classpath", classes, "--output", tmp, test_jar)
        run(tool("aapt2"), "link", "-I", jar, "--manifest", manifest, "-o", apk)
        with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED) as archive:
            archive.write(tmp / "classes.dex", "classes.dex")
        run(tool("apksigner"), "sign", "--ks", key, "--ks-pass", "pass:android", apk)
        run(*adb, "install", app)
        try:
            run(*adb, "install", apk)
            try:
                yield adb
            finally:
                run(*adb, "uninstall", package)
        finally:
            run(*adb, "uninstall", TARGET)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("emulator")
    parser.add_argument("output", type=Path, help="debug build.py output directory")
    args = parser.parse_args()
    with installed_probe(parser, args, PACKAGE, RUNNER) as adb:
        reply = subprocess.check_output([*adb, "shell", "am", "instrument", "-w",
                                         f"{PACKAGE}/{RUNNER}"], text=True, timeout=90)
        print(reply, flush=True)
        if "INSTRUMENTATION_RESULT: quic_identity=passed" not in reply or "INSTRUMENTATION_CODE: -1" not in reply:
            raise SystemExit("QUIC identity probe failed")


if __name__ == "__main__":
    main()
