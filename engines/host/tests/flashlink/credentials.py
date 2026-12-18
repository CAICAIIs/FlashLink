# SPDX-License-Identifier: GPL-3.0-only
"""Check the native --creds command against host-core's local management format."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile


def check(exe: Path, directory: Path) -> None:
    auth = directory / "auth.json"
    args = [str(exe), str(directory / "host.conf"), f"log_path={directory / 'host.log'}",
            f"credentials_file={auth}", "--creds", "flashlink"]
    # A missing password must fail without creating an incomplete management profile.
    if subprocess.run(args, cwd=directory, timeout=20).returncode == 0 or auth.exists():
        raise RuntimeError("Incomplete credentials were accepted")

    auth.write_text('{"keep":true}', encoding="utf-8")
    subprocess.run([*args, "test-only"], check=True, cwd=directory, timeout=20)
    data = json.loads(auth.read_text(encoding="utf-8"))
    digest = hashlib.sha256(("test-only" + data["salt"]).encode()).digest()
    # crates/host-core/src/management.rs::sunshine_hash
    if (data["username"] != "flashlink" or not data["keep"] or not data["salt"]
            or data["password"] != digest[::-1].hex().upper()):
        raise RuntimeError("Native management credential format changed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
