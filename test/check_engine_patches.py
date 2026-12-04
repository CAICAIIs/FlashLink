"""Apply the release patch series to the pinned upstream trees without a native build."""

import argparse
from pathlib import Path
import runpy
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]


def check_series(origin, revision, patches):
    with tempfile.TemporaryDirectory() as repository:
        def git(*args, **kwargs):
            subprocess.run(["git", *args], cwd=repository, check=True, **kwargs)

        git("init", "--quiet", "--bare")
        git("fetch", "--quiet", "--no-tags", "--depth=1", origin, revision)
        git("read-tree", "FETCH_HEAD")
        for patch in patches:
            print(f"Checking {patch.name} against {revision[:12]}", flush=True)
            git("apply", "--cached", "-", input=patch.read_bytes().replace(b"\r\n", b"\n"))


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
                     [android / "moonlight-v12.1.patch", android / "moonlight-live-settings.patch"])
        check_series("https://github.com/moonlight-stream/moonlight-common-c.git", build["COMMON_PIN"],
                     [android / "moonlight-common-live-settings.patch"])


if __name__ == "__main__":
    main()
