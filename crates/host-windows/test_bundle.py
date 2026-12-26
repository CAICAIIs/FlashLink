"""Offline checks for the native engine, Windows runtime and Flutter host bundle."""

import hashlib
import io
import json
import os
import struct
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock
import zipfile

if __package__:
    from . import bundle, engine_manifest, runtime_assets, service_runtime
else:
    import bundle
    import engine_manifest
    import runtime_assets
    import service_runtime

RELEASE_FILES = {
    "flashlink_host.exe": b"host ui",
    "flutter_windows.dll": b"flutter engine",
    "msvcp140.dll": b"crt",
    "vcruntime140.dll": b"crt",
    "vcruntime140_1.dll": b"crt",
    "native_assets.json": b"{}",
    "data/app.so": b"dart aot",
    "data/icudtl.dat": b"icu",
    "data/flutter_assets/AssetManifest.bin": b"manifest",
}


class RuntimeAssets(unittest.TestCase):
    def test_bridge_free_package_needs_a_separate_output(self):
        argv = ["bundle.py", "--engine-dir", ".", "--no-legacy-bridge"]
        with mock.patch("sys.argv", argv), mock.patch("sys.stderr", new_callable=io.StringIO) as errors:
            with self.assertRaises(SystemExit):
                bundle.main()
        self.assertIn("requires an explicit --output", errors.getvalue())

    def test_native_ice_only_build_ignores_leftover_bridge_and_licenses(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(subprocess, "run") as run, \
                mock.patch.object(bundle, "ROOT", Path(folder)):
            # The lightweight Windows job checks out no WAN sources. Model both
            # CMake output and source notices in the same disposable fixture.
            source = bundle.ROOT / "tools/wan-probe/native"
            source.mkdir(parents=True)
            for name in ("libplum-session-leases", "libjuice-stun-observer", "libdatachannel-stun-observer"):
                (source / f"{name}.patch").write_text(name)
            build = bundle.ROOT / "build"
            (build / "wan-licenses").mkdir(parents=True)
            for lib in ("libjuice", "libplum", "libdatachannel", "mbedtls", "nlohmann-json", "plog", "usrsctp"):
                (build / "wan-licenses" / f"{lib}.txt").write_text(lib)
            stale = build / "wan_bridge.exe"
            stale.write_bytes(b"leftover")
            bridge, licenses = bundle.build_wan_native(build, legacy_bridge=False)
            self.assertIsNone(bridge)
            self.assertIn("-DFLASHLINK_LEGACY_BRIDGE=OFF", run.call_args_list[0].args[0])
            self.assertIn("ice_lab", run.call_args.args[0])
            self.assertNotIn("wan_bridge", run.call_args.args[0])
            self.assertEqual({p.name for p in licenses}, {"libjuice.txt", "libplum.txt",
                             "libjuice-stun-observer.patch", "libplum-session-leases.patch"})
            run.reset_mock()
            self.assertEqual(bundle.build_wan_native(build)[0], stale)
            self.assertIn("-DFLASHLINK_LEGACY_BRIDGE=ON", run.call_args_list[0].args[0])
            self.assertIn("wan_bridge", run.call_args.args[0])
            stale.unlink()
            with self.assertRaisesRegex(ValueError, "did not produce"):
                bundle.build_wan_native(build)
            (source / "libplum-session-leases.patch").write_bytes(b"")
            with self.assertRaisesRegex(ValueError, "libplum-session-leases"):
                bundle.build_wan_native(build, legacy_bridge=False)

    def test_host_links_the_packaged_ice_runtime_without_losing_existing_flags(self):
        for key, separator in [("RUSTFLAGS", " "), ("CARGO_ENCODED_RUSTFLAGS", "\x1f")]:
            for flags in ["", "-Cdebuginfo=1"]:
                with self.subTest(key=key, flags=flags), mock.patch.dict(os.environ, {key: flags}, clear=True):
                    env = bundle.host_rust_env("x86_64-pc-windows-msvc", bundle.ROOT)
                    self.assertEqual(env["FLASHLINK_ICE_NATIVE_DIR"], str(bundle.ROOT.resolve()))
                    self.assertEqual(env[key], (flags + separator if flags else "") + "-Ctarget-feature=+crt-static")
                    self.assertEqual(os.environ[key], flags)

    def setUp(self):
        binaries = {"sunshine.exe": b"engine", "sunshinesvc.exe": b"runner"}
        self.files = runtime_assets.collect(bundle.ROOT, {"id": "fixture"}, binaries, b"wan", b"player")

    def test_only_tracked_shader_set_and_managed_desktop(self):
        base = bundle.ROOT / "engines/host/src_assets/windows/assets/shaders/directx"
        shaders = {path.relative_to(base).as_posix() for path in base.rglob("*.hlsl")}
        self.assertEqual(shaders, set(runtime_assets.SHADERS))
        self.assertEqual(len(shaders), len(runtime_assets.SHADERS))
        self.assertEqual(json.loads(self.files["assets/apps.json"]),
                         {"env": {}, "apps": [{"name": "Desktop", "image-path": "desktop.png"}]})
        for icon in ("desktop", "box"):
            self.assertEqual(self.files[f"assets/{icon}.png"],
                             (bundle.ROOT / f"engines/host/src_assets/common/assets/{icon}.png").read_bytes())

    def test_deterministic_archive_and_shared_asset_hashes(self):
        service = service_runtime.service_files(self.files)
        self.files[runtime_assets.MSI] = b"msi"
        archive = bundle.runtime_archive(self.files)
        self.assertEqual(archive, bundle.runtime_archive(dict(reversed(list(self.files.items())))))
        hashes = json.loads(runtime_assets.asset_manifest(self.files))
        self.assertEqual(set(hashes), {*runtime_assets.ASSETS, "flashlink-engine.json"})
        inventory = json.loads(runtime_assets.inventory(self.files, b"launcher", service))
        self.assertEqual(set(inventory["Sunshine/"]), set(self.files))
        self.assertEqual(set(inventory["service"]), set(service))
        self.assertEqual(inventory["service"]["sunshine.exe"], {"same_as": "FlashLinkStream.exe"})
        with zipfile.ZipFile(io.BytesIO(archive)) as package:
            self.assertEqual(set(package.namelist()), {"Sunshine/" + name for name in self.files})
            for name, content in self.files.items():
                data = package.read("Sunshine/" + name)
                self.assertEqual(content, data)
                digest = hashlib.sha256(data).hexdigest()
                self.assertEqual(inventory["Sunshine/"][name]["sha256"], digest)
                if name in hashes:
                    self.assertEqual(hashes[name], digest)
                    self.assertEqual(service[name], data)
        self.files["assets/desktop.png"] += b"x"
        self.assertNotEqual(hashes, json.loads(runtime_assets.asset_manifest(self.files)))

    def test_runtime_rejects_missing_empty_or_unexpected_members(self):
        self.files[runtime_assets.MSI] = b"msi"
        for name in self.files:
            missing = self.files.copy()
            del missing[name]
            for bad in (missing, {**self.files, name: b""}):
                with self.subTest(name=name), self.assertRaises(ValueError):
                    bundle.runtime_archive(bad)
        for name in ("zlib1.dll", "tools/Extra.DLL", "assets/web/index.html", "Assets/Box.png",
                     "assets/aux.dll", "../external.dll", "assets/.. /external.dll", "flashlink-config/state.json"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                bundle.runtime_archive({**self.files, name: b"unexpected"})
            with self.subTest(msi=name), self.assertRaisesRegex(ValueError, "service runtime member"):
                service_runtime.build_msi({**service_runtime.service_files(self.files), name: b"bad"}, "1.0.1")

    def test_ice_only_archive_rejects_extra_bridge_and_still_requires_every_other_member(self):
        self.files[runtime_assets.MSI] = b"msi"
        with self.assertRaises(ValueError):
            bundle.runtime_archive(self.files, legacy_bridge=False)
        del self.files["wan_bridge.exe"]
        for name in self.files:
            with self.subTest(name=name), self.assertRaises(ValueError):
                bundle.runtime_archive({k: v for k, v in self.files.items() if k != name}, legacy_bridge=False)

    def test_rejects_missing_or_empty_asset(self):
        with tempfile.TemporaryDirectory() as root:
            name = "missing.png"
            with self.assertRaises(ValueError):
                runtime_assets.read_asset(Path(root), name)
            (Path(root) / name).touch()
            with self.assertRaises(ValueError):
                runtime_assets.read_asset(Path(root), name)


class EngineBuild(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="flashlink-engine-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.engine = self.root / "output"
        self.engine.mkdir()
        self.source = self.root / "engines/host/src/main.cpp"
        self.lock = self.root / "engines/host/cmake/dependencies/flashlink.cmake"
        for name in (*engine_manifest.BUILD_FILES, "engines/host/build.sh", "engines/host/CMakeLists.txt",
                     "engines/host/LICENSE", "engines/host/src/main.cpp",
                     "engines/host/cmake/dependencies/flashlink.cmake",
                     "engines/host/cmake/dependencies/Boost_Sunshine.cmake", "release/versions.json"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode())
        self.release = self.root / "release/versions.json"
        self.release.write_bytes(b'{"windows":{"version":"1.3.0","build":327}}')
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        subprocess.run(["git", "-c", "core.autocrlf=false", "add", "."], cwd=self.root, check=True)
        self.tools = dict.fromkeys(engine_manifest.PACKAGES, "1.0-1")
        self.recipe = engine_manifest.inputs(self.root, self.tools)
        identity = engine_manifest.build_id(self.recipe)
        for name, role in engine_manifest.BINARIES.items():
            (self.engine / name).write_bytes(b"MZ" + role + f"FlashLink-Build-ID={identity}\0".encode())
        shutil.copyfile(self.root / "engines/host/LICENSE", self.engine / "Sunshine-LICENSE")
        self.record, self.binaries = engine_manifest.manifest(self.root, self.engine, self.recipe)
        self.path = self.engine / engine_manifest.MANIFEST
        self.path.write_text(json.dumps(self.record))

    def test_package_versions_use_ucrt64_and_pacman_casing(self):
        listing = "gcc 0.1\n" + "".join(f"mingw-w64-ucrt-x86_64-{name} {version}\n"
                                        for name, version in self.tools.items()).replace("minhook", "MinHook")
        target = "x86_64-w64-mingw32\r\n"
        with mock.patch.object(os, "environ", {"MSYSTEM": "UCRT64"}), mock.patch.object(
                subprocess, "check_output", side_effect=[target, listing, target, "gcc 0.1\n"]):
            self.assertEqual(engine_manifest.toolchain(), self.tools)
            with self.assertRaisesRegex(ValueError, "Missing UCRT64"):
                engine_manifest.toolchain()

    def test_prepare_emits_only_the_id_and_invalidates_previous_record(self):
        with mock.patch.object(engine_manifest, "ROOT", self.root), mock.patch.object(
                engine_manifest, "toolchain", return_value=self.tools), mock.patch(
                "sys.argv", ["engine_manifest.py", "prepare", str(self.engine)]), mock.patch(
                "sys.stdout", new_callable=io.StringIO) as output:
            engine_manifest.main()
        self.assertEqual(output.getvalue(), self.record["build_id"])
        self.assertFalse(self.path.exists())

    def test_packages_the_verified_pair_and_preserves_runtime_layout(self):
        record, binaries = engine_manifest.verify(self.root, self.engine)
        # A later file swap cannot substitute different bytes in the archive.
        (self.engine / "sunshine.exe").write_bytes(b"replaced")
        files = runtime_assets.collect(bundle.ROOT, record, binaries, b"wan", b"player")
        data = bundle.runtime_archive({**files, runtime_assets.MSI: b"msi"})
        with zipfile.ZipFile(io.BytesIO(data)) as package:
            self.assertNotIn(bundle.LEGACY_MEMBER, package.namelist())
            self.assertFalse(any(name.endswith(".patch") for name in package.namelist()))
            self.assertEqual(json.loads(package.read("Sunshine/flashlink-engine.json")), self.record)
            self.assertEqual(package.read("Sunshine/wan_bridge.exe"), b"wan")
            self.assertEqual(package.read("Sunshine/flashlink-player.exe"), b"player")
        files = service_runtime.service_files(files)
        self.assertEqual(files["sunshine.exe"], self.binaries["sunshine.exe"])
        self.assertEqual(files["tools/sunshinesvc.exe"], self.binaries["sunshinesvc.exe"])
        self.assertEqual(json.loads(files["flashlink-engine.json"]), self.record)

    def test_host_pins_only_the_bridge_in_its_own_archive(self):
        bridge = self.root / "wan_bridge.exe"
        bridge.write_bytes(b"bridge")
        player = self.root / "player.exe"
        player.write_bytes(b"player")
        pin = "FLASHLINK_WAN_EXE_SHA256"
        ui = hashlib.sha256(b"ui").hexdigest()
        for enabled in (False, True):
            def cargo(command, *, env, **kwargs):
                self.assertEqual(command[command.index("--features") + 1],
                                 "native-ice" if enabled else "no-legacy-bridge")
                if enabled:
                    self.assertEqual(env[pin], hashlib.sha256(b"bridge").hexdigest())
                else:
                    self.assertNotIn(pin, env)
                host = self.root / "host.exe"
                host.write_bytes(self.release.read_bytes() + b"".join(
                    value.encode() for key, value in env.items()
                    if key.endswith("_SHA256") or key == "FLASHLINK_ENGINE_ASSET_MANIFEST"))
                return "\n".join(json.dumps({"target": {"name": name}, "executable": str(path)})
                                 for name, path in (("flashlink-host", host), ("portable-launcher", player)))

            with self.subTest(enabled=enabled), mock.patch.object(os, "environ", {**os.environ, pin: "stale"}), \
                    mock.patch.object(service_runtime, "build_msi", return_value=b"msi"), \
                    mock.patch.object(subprocess, "check_output", side_effect=cargo):
                data, _, _, inventory = bundle.build_host((self.record, self.binaries), "x86_64-pc-windows-msvc",
                                                          ui, bridge if enabled else None, player, self.release, self.root)
                self.assertEqual("wan_bridge.exe" in json.loads(inventory)["Sunshine/"], enabled)
                with zipfile.ZipFile(io.BytesIO(data)) as archive:
                    self.assertEqual("Sunshine/wan_bridge.exe" in archive.namelist(), enabled)

    def test_rejects_stale_source_lock_icon_and_release(self):
        for path in (self.source, self.lock, self.root / engine_manifest.BUILD_FILES[0], self.release):
            with self.subTest(path=path):
                before = path.read_bytes()
                path.write_bytes(before.replace(b"327", b"328") if path == self.release else before + b"x")
                with self.assertRaisesRegex(ValueError, "build ID"):
                    engine_manifest.verify(self.root, self.engine)
                path.write_bytes(before)

    def test_rejects_untracked_inputs_including_ignored_headers(self):
        (self.root / ".gitignore").write_text("*.h\n")
        for name in ("untracked.h", "CMakeLists.txt", "version.h.in"):
            with self.subTest(name=name):
                path = self.source.with_name(name)
                path.write_bytes(b"unexpected input")
                with self.assertRaisesRegex(ValueError, "Untracked"):
                    engine_manifest.verify(self.root, self.engine)
                path.unlink()

    def test_cannot_record_engine_as_service_even_with_matching_build_id(self):
        shutil.copyfile(self.engine / "sunshine.exe", self.engine / "sunshinesvc.exe")
        with self.assertRaisesRegex(ValueError, "sunshinesvc.exe"):
            engine_manifest.manifest(self.root, self.engine, self.recipe)

    def test_rejects_modified_manifest_and_legacy_record(self):
        for field, value in (("options", {"configuration": "Debug"}),
                             ("toolchain", {**self.tools, "gcc": "different"}),
                             ("source_sha256", "old"), ("dependencies_sha256", "old")):
            with self.subTest(field=field):
                current = {**self.record, "inputs": {**self.recipe, field: value}}
                self.path.write_text(json.dumps(current))
                with self.assertRaises(ValueError):
                    engine_manifest.verify(self.root, self.engine)
        self.path.unlink()
        (self.engine / "flashlink-engine.txt").write_text("legacy")
        with self.assertRaisesRegex(ValueError, "Missing"):
            engine_manifest.verify(self.root, self.engine)

    def test_rejects_tampering_and_mixed_build_ids_even_with_updated_hashes(self):
        for name, data in self.binaries.items():
            with self.subTest(name=name):
                path = self.engine / name
                path.write_bytes(data + b"changed")
                with self.assertRaisesRegex(ValueError, "Stale"):
                    engine_manifest.verify(self.root, self.engine)
                wrong = data.replace(self.record["build_id"].encode(), b"f" * 64)
                path.write_bytes(wrong)
                hashes = {**self.record["sha256"], name: hashlib.sha256(wrong).hexdigest()}
                self.path.write_text(json.dumps({**self.record, "sha256": hashes}))
                with self.assertRaisesRegex(ValueError, "build ID"):
                    engine_manifest.verify(self.root, self.engine)
                self.path.write_text(json.dumps(self.record))
                path.write_bytes(data)
        (self.engine / "Sunshine-LICENSE").write_bytes(b"wrong license")
        with self.assertRaisesRegex(ValueError, "license"):
            engine_manifest.verify(self.root, self.engine)


class ServiceRuntime(unittest.TestCase):
    def test_rebuilt_runtime_has_an_upgrade_product_code(self):
        version = "1.2.326"
        original = {"sunshine.exe": b"engine", "tools/sunshinesvc.exe": b"service"}
        rebuilt = {**original, "tools/sunshinesvc.exe": b"updated service"}
        self.assertEqual(service_runtime.product_code(version, original),
                         service_runtime.product_code(version, dict(reversed(list(original.items())))))
        self.assertNotEqual(service_runtime.product_code(version, original),
                            service_runtime.product_code(version, rebuilt))

    def test_runner_resolves_the_engine_without_packaging_the_ui_or_user_profile(self):
        files = runtime_assets.collect(bundle.ROOT, {"id": "fixture"},
                                       {"sunshine.exe": b"managed engine", "sunshinesvc.exe": b"service"},
                                       b"user WAN bridge", b"client")
        files.update({"sunshine.exe": b"portable launcher", "assets/web/index.html": b"legacy",
                      "flashlink-config/sunshine.conf": b"user config", "machine-stream.conf": b"prep_cmd = unwanted"})
        image = service_runtime.service_files(files)
        self.assertEqual(set(image), {"sunshine.exe", "tools/sunshinesvc.exe", "flashlink-engine.json",
                                      "machine-stream.conf", *runtime_assets.ASSETS})
        self.assertEqual(image["sunshine.exe"], b"managed engine")
        settings = dict(line.split(" = ") for line in image["machine-stream.conf"].decode().splitlines()
                        if line and not line.startswith("#"))
        self.assertEqual(settings["file_apps"], "../assets/apps.json")
        self.assertEqual(settings["capture"], "ddx")
        self.assertEqual(settings["credentials_file"], "auth.json")
        self.assertNotIn("prep_cmd", settings)
        self.assertEqual(json.loads(image["assets/apps.json"]),
                         {"env": {}, "apps": [{"name": "Desktop", "image-path": "desktop.png"}]})
        del files[runtime_assets.ENGINE]
        with self.assertRaises(KeyError):
            service_runtime.service_files(files)


class BundledDriver(unittest.TestCase):
    def test_embedded_driver_assets_match_release_digests(self):
        for name, digest in bundle.VDD_DIGESTS.items():
            with self.subTest(name=name):
                asset = (bundle.ASSETS / "mttvdd" / name).read_bytes()
                self.assertEqual(hashlib.sha256(asset).hexdigest(), digest)


class UiStaging(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="flashlink-bundle-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.release = self.root / "Release"
        self.release.mkdir()
        self.populate()

    def populate(self, files=RELEASE_FILES):
        for name, body in files.items():
            path = self.release / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body)

    def test_includes_every_release_file(self):
        staged = bundle.ui_files(self.release)
        self.assertEqual(sorted(staged), sorted(RELEASE_FILES))
        for name, path in staged.items():
            self.assertTrue(path.is_file(), name)

    def test_ice_only_package_rejects_stale_bridge_in_the_ui_overlay(self):
        self.populate({"data/WAN_BRIDGE.exe": b"old"})
        argv = ["bundle.py", "--engine-dir", ".", "--no-legacy-bridge",
                "--ui-dir", str(self.release), "--output", str(self.root / "test.zip")]
        with mock.patch("sys.argv", argv), mock.patch("sys.stderr", new_callable=io.StringIO) as errors:
            with self.assertRaises(SystemExit):
                bundle.main()
        self.assertIn("Remove wan_bridge.exe", errors.getvalue())

    def test_gui_overlay_has_valid_bounds_digest_and_files(self):
        staged = bundle.ui_files(self.release)
        host = b"MZ" + bundle.UI_MAGIC
        image = bundle.embed_ui(host, bundle.ui_archive(staged))
        digest, size, magic = struct.unpack("<32sQ16s", image[-56:])
        self.assertEqual(magic, bundle.UI_MAGIC)
        self.assertEqual(len(host) + size + 56, len(image))
        payload = image[len(host):-56]
        self.assertEqual(hashlib.sha256(payload).digest(), digest)
        with zipfile.ZipFile(io.BytesIO(payload)) as package:
            for name, data in RELEASE_FILES.items():
                self.assertEqual(package.read(name), data)

    def test_missing_build_directory_explains_how_to_build(self):
        with self.assertRaisesRegex(ValueError, r"flutter build windows --release"):
            bundle.ui_files(self.root / "missing")

    def test_missing_required_entries_are_named(self):
        for relative in bundle.UI_REQUIRED:
            with self.subTest(missing=relative):
                shutil.rmtree(self.release)
                self.release.mkdir()
                self.populate()
                target = self.release / relative
                if target.is_dir():
                    shutil.rmtree(target)
                else:
                    target.unlink()
                with self.assertRaises(ValueError) as caught:
                    bundle.ui_files(self.release)
                self.assertIn(relative, str(caught.exception))

    def test_rejects_a_symlink_inside_the_build(self):
        target = self.release / "data/app.so"
        target.unlink()
        try:
            target.symlink_to(self.release / "data/icudtl.dat")
        except (OSError, NotImplementedError):
            self.skipTest("Creating symlinks is not permitted for this user")
        with self.assertRaisesRegex(ValueError, r"symbolic link"):
            bundle.ui_files(self.release)


if __name__ == "__main__":
    unittest.main()
