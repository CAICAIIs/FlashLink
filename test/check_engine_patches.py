"""Apply the release patch series to the pinned upstream trees without a native build."""

import argparse
from pathlib import Path
import runpy
import subprocess
import tempfile
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]


def check_backup_rules(repository):
    def xml(path):
        source = subprocess.check_output(["git", "show", ":app/src/main/" + path], cwd=repository)
        return ET.fromstring(source)

    android = "{http://schemas.android.com/apk/res/android}"
    application = xml("AndroidManifest.xml").find("application")
    if (application is None or application.get(android + "fullBackupContent") != "@xml/backup_rules"
            or application.get(android + "dataExtractionRules") != "@xml/backup_rules_s"):
        raise ValueError("The Android manifest must use the tested backup rules")

    modern = xml("res/xml/backup_rules_s.xml")
    required = {("file", "client.key"), ("file", "client.crt"), ("file", "uniqueid"), ("database", ".")}
    for rules in [xml("res/xml/backup_rules.xml"), modern.find("cloud-backup"), modern.find("device-transfer")]:
        if rules is None:
            raise ValueError("Missing Android cloud backup or device transfer rules")
        excluded = {(item.get("domain"), item.get("path")) for item in rules.findall("exclude")}
        if missing := required - excluded:
            raise ValueError(f"Android {rules.tag} could transfer a device identity: {sorted(missing)}")


def check_series(origin, revision, patches, verify=None):
    with tempfile.TemporaryDirectory() as repository:
        def git(*args, **kwargs):
            subprocess.run(["git", *args], cwd=repository, check=True, **kwargs)

        git("init", "--quiet", "--bare")
        git("fetch", "--quiet", "--no-tags", "--depth=1", origin, revision)
        git("read-tree", "FETCH_HEAD")
        for patch in patches:
            print(f"Checking {patch.name} against {revision[:12]}", flush=True)
            git("apply", "--cached", "-", input=patch.read_bytes().replace(b"\r\n", b"\n"))
        if verify:
            verify(repository)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", choices=["sunshine", "moonlight"])
    args = parser.parse_args()
    if args.engine == "sunshine":
        bundle = runpy.run_path(str(ROOT / "crates/host-windows/bundle.py"))
        check_series("https://github.com/SunshineStream/Sunshine.git", bundle["ENGINE_COMMIT"],
                     [bundle["ENGINE_PATCH"]])
    else:
        android = ROOT / "apps/android"
        build = runpy.run_path(str(android / "build.py"))
        check_series(build["ORIGIN"], build["PIN"],
                     [android / "moonlight-v12.1.patch", android / "moonlight-live-settings.patch"],
                     verify=check_backup_rules)
        check_series("https://github.com/moonlight-stream/moonlight-common-c.git", build["COMMON_PIN"],
                     [android / "moonlight-common-live-settings.patch"])


if __name__ == "__main__":
    main()
