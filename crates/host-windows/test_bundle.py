"""Offline checks for the bundled display driver and Flutter Desktop host UI."""

import importlib.util
import hashlib
import io
import struct
from pathlib import Path
import shutil
import tempfile
import unittest
import zipfile

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("host_bundle", HERE / "bundle.py")
bundle = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bundle)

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
