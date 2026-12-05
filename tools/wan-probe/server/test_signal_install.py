# SPDX-License-Identifier: GPL-3.0-only
import hashlib
import json
import os
from pathlib import Path
import ssl
import subprocess
import sys
import tempfile
import unittest


INSTALLER = Path(__file__).with_name("install-signal.py")


class SignalProfileTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.directory = Path(folder.name) / "identity"

    def prepare(self, host, *args, success=True):
        proc = subprocess.run([sys.executable, INSTALLER, host, "--prepare", self.directory, *args],
                              capture_output=True, text=True)
        if success:
            self.assertEqual(proc.returncode, 0, proc.stderr)
        else:
            self.assertNotEqual(proc.returncode, 0)

    def test_profile_pins_the_leaf_with_matching_ip_san_and_keeps_the_key(self):
        self.prepare("192.0.2.8", "--https-port", "28443", "--stun-port", "28789")
        profile = json.loads((self.directory / "client.json").read_text())
        self.assertEqual(set(profile), {"url", "stun", "caPem", "certSha256"})
        self.assertEqual(profile["url"], "https://192.0.2.8:28443")
        self.assertEqual(profile["stun"], "stun:192.0.2.8:28789")
        self.assertEqual(profile["certSha256"], hashlib.sha256(ssl.PEM_cert_to_DER_cert(profile["caPem"])).hexdigest())
        cert = self.directory / "server.pem"
        key = self.directory / "server.key"
        self.assertEqual(cert.read_text(), profile["caPem"])
        self.assertIn("IP Address:192.0.2.8", subprocess.check_output(
            ["openssl", "x509", "-in", cert, "-noout", "-ext", "subjectAltName"], text=True))
        ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER).load_cert_chain(cert, key)
        conf = (self.directory / "stun.conf").read_text().splitlines()
        self.assertIn("stun-only", conf)
        self.assertIn("listening-port=28789", conf)
        if os.name == "posix":
            self.assertEqual(key.stat().st_mode & 0o077, 0)
        before = {p.name: p.read_bytes() for p in self.directory.iterdir()}
        self.prepare("192.0.2.8", "--https-port", "28443", "--stun-port", "28789")
        self.prepare("other.example.org", success=False)
        self.assertEqual(before, {p.name: p.read_bytes() for p in self.directory.iterdir()})

    def test_dns_and_independent_ipv6_stun(self):
        self.prepare("Signal.Example.org", "--external-stun", "stun:[2001:db8::7]:3478")
        data = json.loads((self.directory / "client.json").read_text())
        self.assertEqual(data["url"], "https://signal.example.org:8443")
        self.assertEqual(data["stun"], "stun:[2001:db8::7]:3478")
        self.assertFalse((self.directory / "stun.conf").exists())
        self.assertIn("DNS:signal.example.org", subprocess.check_output(
            ["openssl", "x509", "-in", self.directory / "server.pem", "-noout", "-ext", "subjectAltName"], text=True))

    def test_invalid_endpoints_leave_directory_untouched(self):
        for host, args in [("https://other.test/path", []), ("239.1.2.3", []),
                           ("signal.test", ["--stun-port", "0"]),
                           ("signal.test", ["--external-stun", "turn:other.test:3478"]),
                           ("signal.test", ["--external-stun", "stun:user@other.test"])]:
            with self.subTest(host=host, args=args):
                self.prepare(host, *args, success=False)
                self.assertFalse(self.directory.exists())
