"""Run against the unpacked Windows engine without a GPU or installed service."""

import ctypes
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET


def read_manifest(executable):
    """Read resource 1/RT_MANIFEST from the packaged PE without executing it."""
    win = ctypes.WinDLL("kernel32", use_last_error=True)
    ptr = ctypes.c_void_p
    win.LoadLibraryExW.argtypes = (ctypes.c_wchar_p, ptr, ctypes.c_uint)
    win.LoadLibraryExW.restype = ptr
    win.FindResourceW.argtypes = (ptr, ptr, ptr)
    win.FindResourceW.restype = ptr
    win.SizeofResource.argtypes = (ptr, ptr)
    win.LoadResource.argtypes = (ptr, ptr)
    win.LoadResource.restype = ptr
    win.LockResource.argtypes = (ptr,)
    win.LockResource.restype = ptr
    win.FreeLibrary.argtypes = (ptr,)
    module = win.LoadLibraryExW(str(executable), None, 2)  # LOAD_LIBRARY_AS_DATAFILE
    if not module:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        resource = win.FindResourceW(module, 1, 24)
        if not resource:
            raise ctypes.WinError(ctypes.get_last_error())
        size = win.SizeofResource(module, resource)
        data = win.LockResource(win.LoadResource(module, resource))
        if not size or not data:
            raise ctypes.WinError(ctypes.get_last_error())
        return ET.fromstring(ctypes.string_at(data, size))
    finally:
        win.FreeLibrary(module)


@unittest.skipUnless(sys.platform == "win32" and "FLASHLINK_TEST_ENGINE" in os.environ,
                     "Set FLASHLINK_TEST_ENGINE to the unpacked Sunshine directory")
class UnicodeEngineTest(unittest.TestCase):
    def setUp(self):
        source = Path(os.environ["FLASHLINK_TEST_ENGINE"]).resolve()
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=source.parent))) / "闪连 测试 🚀"
        self.engine = root / "程序 目录"
        self.profile = root / "用户 配置"
        self.engine.mkdir(parents=True)
        self.profile.mkdir()
        self.exe = self.engine / "FlashLinkStream.exe"
        shutil.copyfile(source / self.exe.name, self.exe)
        for dll in source.glob("*.dll"):
            shutil.copyfile(dll, self.engine / dll.name)

    def engine_run(self, *args, success=True):
        env = dict(os.environ, FLASHLINK_ENGINE_STATE_DIR=str(self.profile))
        run = subprocess.run([self.exe, *args], cwd=self.engine, env=env,
                             capture_output=True, timeout=30, creationflags=subprocess.CREATE_NO_WINDOW)
        self.assertEqual(run.returncode == 0, success, (run.returncode, run.stdout, run.stderr))
        return run

    def test_config_and_logs(self):
        manifest = read_manifest(self.exe)
        self.assertEqual(manifest.findtext(".//{http://schemas.microsoft.com/SMI/2019/WindowsSettings}activeCodePage"),
                         "UTF-8")
        config = self.profile / "主机 设置.conf"
        log = self.profile / "串流 日志.log"
        apps = self.profile / "桌面 应用.json"
        auth = self.profile / "授权 记录.json"
        apps.write_text('{"env":{},"apps":[]}', encoding="utf-8")
        config.write_text(f"log_path = {log}\nfile_apps = {apps}\n", encoding="utf-8")
        # Exercise config parsing, CLI overrides, logging and JSON persistence
        # before display initialization, even on headless CI runners.
        auth.write_text('{"keep":"ok"}', encoding="utf-8")
        self.engine_run(config, f"credentials_file={auth}", "--creds", "test-user", "test-only")
        saved = json.loads(auth.read_text(encoding="utf-8"))
        self.assertEqual((saved["username"], saved["keep"]), ("test-user", "ok"))
        self.assertIn("FlashLink Stream Engine", log.read_text(encoding="utf-8"))
        self.engine_run(config, "--version")
        self.assertTrue(log.with_suffix(".log.1").is_file())
        # A file in place of the config parent must fail before logging starts.
        failed = self.engine_run(config / "不存在.conf", "--version", success=False)
        self.assertIn(b"Failed to apply config:", failed.stderr)

    def test_identity_is_create_only(self):
        key = self.profile / "flashlink-key.pem"
        cert = self.profile / "flashlink-cert.pem"
        self.engine_run("--flashlink-identity", self.profile)
        original = (key.read_bytes(), cert.read_bytes())
        self.assertIn(b"PRIVATE KEY", original[0])
        self.assertIn(b"BEGIN CERTIFICATE", original[1])
        self.engine_run("--flashlink-identity", self.profile, success=False)
        self.assertEqual((key.read_bytes(), cert.read_bytes()), original)
        key.unlink()
        self.engine_run("--flashlink-identity", self.profile, success=False)
        self.assertFalse(key.exists())
        self.assertEqual(cert.read_bytes(), original[1])


if __name__ == "__main__":
    unittest.main()
