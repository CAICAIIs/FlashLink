"""Apply the release patch series to the pinned upstream trees without a native build."""

import argparse
from pathlib import Path
import runpy
import struct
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


def check_brand_icons(repository, brand):
    """The patched upstream tree must not keep any Moonlight brand icon resource."""
    tree = subprocess.check_output(["git", "write-tree"], cwd=repository, text=True).strip()
    tracked = subprocess.check_output(["git", "ls-tree", "-r", "--name-only", tree, "app/src/main/res"],
                                      cwd=repository, text=True).split()
    leftovers = sorted({path for path in tracked if Path(path).stem in brand})
    if leftovers:
        raise ValueError(f"The patched Moonlight tree still ships brand icon resources: {leftovers}")


def check_moonlight_tree(repository, brand):
    check_backup_rules(repository)
    check_brand_icons(repository, brand)


def string_pool(strings):
    """Build a UTF-8 string pool chunk for the brand resource guard fixture."""
    data, offsets = b"", []
    for text in strings:
        raw = text.encode("utf-8")
        offsets.append(len(data))
        data += bytes([len(text), len(raw)]) + raw + b"\x00"
    header = 28
    body = struct.pack("<IIIII", len(strings), 0, 0x100, header + 4 * len(strings), 0)
    body += b"".join(struct.pack("<I", offset) for offset in offsets) + data
    # body already holds the five header fields, so the chunk is 8 bytes longer than body.
    return struct.pack("<HHI", 0x0001, header, 8 + len(body)) + body


def type_chunk(type_id, entries):
    """Build a type chunk whose entries are (key index, value string index) pairs."""
    config = struct.pack("<I", 28) + bytes(24)
    header = 20 + len(config)
    offsets, payload = b"", b""
    for key, value in entries:
        offsets += struct.pack("<I", len(payload))
        payload += struct.pack("<HHI", 8, 0, key) + struct.pack("<HBBI", 8, 0, 0x03, value)
    size = header + len(offsets) + len(payload)
    return (struct.pack("<HHIBBHII", 0x0201, header, size, type_id, 0, 0, len(entries), header + len(offsets))
            + config + offsets + payload)


def resource_table(types, keys, chunks, values):
    """Build a minimal resources.arsc table holding one package."""
    type_pool, key_pool = string_pool(types), string_pool(keys)
    body = type_pool + key_pool + b"".join(chunks)
    header = 288
    package = (struct.pack("<HHI", 0x0200, header, header + len(body)) + struct.pack("<I", 0x7F)
               + "com.example".encode("utf-16-le").ljust(256, b"\x00")
               + struct.pack("<IIIII", header, len(types) - 1, header + len(type_pool), len(keys) - 1, 0)
               + body)
    value_pool = string_pool(values)
    return struct.pack("<HHII", 0x0002, 12, 12 + len(value_pool) + len(package), 1) + value_pool + package


def check_brand_resources(build):
    """The APK guard must match brand resources by type and entry name, not by any string."""
    leftovers = build["moonlight_brand_resources"]
    value_only = resource_table(["string"], ["example"], [type_chunk(1, [(0, 0)])], ["ic_launcher"])
    if leftovers(value_only):
        raise ValueError("The brand resource guard must ignore plain string values")
    other_type = resource_table(["string"], ["ic_launcher"], [type_chunk(1, [(0, 0)])], ["FlashLink"])
    if leftovers(other_type):
        raise ValueError("The brand resource guard must ignore entries outside brand resource types")
    lime = resource_table(["drawable"], ["ic_lime_layer"], [type_chunk(1, [(0, 0)])],
                          ["res/drawable/ic_lime_layer.xml"])
    if leftovers(lime) != {"ic_lime_layer"}:
        raise ValueError("The brand resource guard must report the Moonlight lime layer")
    table = resource_table(
        ["drawable", "mipmap", "color", "string"],
        ["ic_launcher", "ic_pc_scut", "ic_launcher_background", "ic_lime_layer", "fl_launcher", "example"],
        [type_chunk(1, [(0, 1), (4, 1)]), type_chunk(2, [(1, 1)]),
         type_chunk(3, [(2, 1)]), type_chunk(4, [(3, 0), (5, 0)])],
        ["ic_launcher", "res/drawable/fl_launcher.png"])
    if leftovers(table) != {"ic_launcher", "ic_pc_scut", "ic_launcher_background"}:
        raise ValueError("The brand resource guard must report brand entries of brand resource types")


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
                     verify=lambda repository: check_moonlight_tree(repository,
                                                                                build["MOONLIGHT_BRAND_RESOURCES"]))
        check_brand_resources(build)
        check_series("https://github.com/moonlight-stream/moonlight-common-c.git", build["COMMON_PIN"],
                     [android / "moonlight-common-live-settings.patch"])


if __name__ == "__main__":
    main()
