"""Exercise managed discovery on macOS without capture, TCC prompts or a user profile."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def check(condition, detail):
    if not condition:
        raise RuntimeError(detail)


def exercise(host, stage, root):
    record = json.loads((stage / "flashlink-engine.json").read_bytes())
    engine = stage / "FlashLinkStream"
    home = root / "测试用户"
    home.mkdir()
    state = root / "状态 目录"
    env = dict(os.environ, HOME=str(home), FLASHLINK_ENGINE_STATE_DIR=str(state),
               FLASHLINK_SUNSHINE_BIN="/opt/homebrew/bin/sunshine")
    # A real executable in the launch directory must never win discovery.
    decoy = root / "FlashLinkStream"
    decoy.write_text("#!/bin/sh\nexit 1\n", encoding="ascii")
    decoy.chmod(0o755)

    def run(*args, ok=True):
        proc = subprocess.run(args, cwd=root, env=env, text=True, stdin=subprocess.DEVNULL,
                              capture_output=True, timeout=20)
        check((proc.returncode == 0) == ok, f"{args} returned {proc.returncode}: {proc.stderr}")
        return proc.stdout

    def verify(exe, expected, *args):
        actual = json.loads(run(exe, "--check-engine", *args))
        check(actual == {"path": str(expected.resolve()), "version": record["inputs"]["version"],
                         "build_id": record["build_id"]}, f"Unexpected engine: {actual}")
        print(f"Verified {actual}")

    verify(host, engine)
    contents = root / "测试 主机.app" / "Contents"
    relocated = contents / "MacOS" / host.name
    relocated.parent.mkdir(parents=True)
    shutil.copy2(host, relocated)
    run(relocated, "--check-engine", ok=False)
    copied = contents / "Helpers"
    shutil.copytree(stage, copied)
    image = copied / engine.name
    verify(relocated, image)
    verify(host, image, "--engine", image)
    check(not state.exists(), "Checking an engine created a profile")

    output = run(image, "--version")
    check("FlashLink Stream Engine " + record["inputs"]["version"] in output
          and "FlashLink-Build-ID=" + record["build_id"] in output, output)
    check((state / "sunshine.conf").is_file(), "Native state override was ignored")
    check(not (home / ".config/sunshine").exists(), "Touched an unmanaged Sunshine profile")
    run(image, "--test-local-management", ok=False)
    run(image, "--test-native", ok=False)
    # Deliberately corrupt only the temporary copy, never the build output.
    with image.open("ab") as binary:
        binary.write(b"stale")
    run(relocated, "--check-engine", ok=False)
    bad = dict(record, sha256=hashlib.sha256(image.read_bytes()).hexdigest(), marker_offset=0)
    (copied / "flashlink-engine.json").write_text(json.dumps(bad), encoding="utf-8")
    run(host, "--check-engine", "--engine", image, ok=False)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), Path(tmp))
