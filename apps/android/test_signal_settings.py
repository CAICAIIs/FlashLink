# SPDX-License-Identifier: GPL-3.0-only
"""Run the profile/Keystore regression on a disposable Android emulator.

Requires JDK 17, ANDROID_HOME, SDK 36 and build-tools 35.0.0.
Example: python apps/android/test_signal_settings.py emulator-5554
"""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

ANDROID = Path(__file__).resolve().parent
PACKAGE = "dev.flashlink.test.signalsettings"
RUNNER = "com.limelight.FlashLinkSignalSettingsTest"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("emulator", help="adb serial of a running test emulator")
    args = parser.parse_args()
    if not args.emulator.startswith("emulator-"):
        parser.error("Select a disposable test emulator.")
    sdk = Path(os.environ["ANDROID_HOME"])
    android_jar = sdk / "platforms/android-36/android.jar"
    tools = sdk / "build-tools/35.0.0"
    def tool(name):
        if os.name == "nt":
            name += ".bat" if name in ("apksigner", "d8") else ".exe"
        return tools / name

    adb = [sdk / "platform-tools" / ("adb.exe" if os.name == "nt" else "adb"), "-s", args.emulator]
    package_path = subprocess.check_output([*adb, "shell", "pm", "list", "packages", PACKAGE], text=True)
    if PACKAGE in package_path:
        raise SystemExit(f"Test package {PACKAGE} is already installed on this emulator.")

    def run(*cmd):
        subprocess.run(cmd, check=True)

    with tempfile.TemporaryDirectory() as folder:
        tmp = Path(folder)
        assets = tmp / "assets"
        assets.mkdir()
        shutil.copy(ANDROID.parents[1] / "release/wan-service.json", assets)
        manifest = tmp / "AndroidManifest.xml"
        manifest.write_text(f'''<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="{PACKAGE}">
            <uses-sdk android:minSdkVersion="24" android:targetSdkVersion="30"/>
            <instrumentation android:name="{RUNNER}" android:targetPackage="{PACKAGE}"/>
            <application android:label="FlashLink signal settings test"/>
            </manifest>''', encoding="utf-8")
        classes = tmp / "classes"
        classes.mkdir()
        run("javac", "--release", "11", "-encoding", "UTF-8", "-cp", android_jar,
            "-sourcepath", ANDROID / "src/main/java", "-d", classes,
            ANDROID / "src/androidTest/java/com/limelight/FlashLinkSignalSettingsTest.java")
        jar, apk = tmp / "classes.jar", tmp / "test.apk"
        run("jar", "cf", jar, "-C", classes, ".")
        run(tool("d8"), "--min-api", "24", "--lib", android_jar, "--output", tmp, jar)
        run(tool("aapt2"), "link", "-I", android_jar, "--manifest", manifest, "-A", assets, "-o", apk)
        with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED) as archive:
            archive.write(tmp / "classes.dex", "classes.dex")
        key = tmp / "debug.jks"
        run("keytool", "-genkeypair", "-keystore", key, "-alias", "fixture", "-storepass", "android",
            "-keypass", "android", "-keyalg", "RSA", "-dname", "CN=FlashLink Test", "-validity", "1")
        run(tool("apksigner"), "sign", "--ks", key, "--ks-pass", "pass:android", apk)
        run(*adb, "install", apk)
        try:
            reply = subprocess.check_output([*adb, "shell", "am", "instrument", "-w", f"{PACKAGE}/{RUNNER}"], text=True)
            print(reply)
            if "INSTRUMENTATION_RESULT: settings=passed" not in reply or "INSTRUMENTATION_CODE: -1" not in reply:
                raise SystemExit("Settings regression failed")
        finally:
            run(*adb, "uninstall", PACKAGE)


if __name__ == "__main__":
    main()
