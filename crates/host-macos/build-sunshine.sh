#!/usr/bin/env bash
# Build Sunshine (v2026.914.233613) as the Phase 1 macOS 14.2+ streaming engine.
# Prerequisites (Homebrew):
#   brew install cmake ninja pkg-config boost miniupnpc openssl@3 opus node
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
work=${1:-"$root/target/sunshine-macos"}
mkdir -p "$work"
work=$(cd "$work" && pwd)

revision=63d35f702ee9e362e43263742981836ec0710384
src="$work/src-${revision:0:12}"
build="$work/cmake-build-${revision:0:12}"

for tool in git cmake ninja pkg-config npm; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required build tool: $tool" >&2
        echo "Install prerequisites with: brew install cmake ninja pkg-config boost miniupnpc openssl@3 opus node" >&2
        exit 1
    fi
done

if [[ ! -d "$src/.git" ]]; then
    git clone --depth 1 --branch v2026.914.233613 https://github.com/SunshineStream/Sunshine.git "$src"
fi
[[ $(git -C "$src" rev-parse HEAD) == "$revision" ]]
git -C "$src" submodule update --init --depth 1 --jobs 6
git -C "$src" submodule update --init --recursive --depth 1 --jobs 6 -- \
    third-party/moonlight-common-c third-party/libdisplaydevice third-party/lizardbyte-common

export BUILD_VERSION=v2026.914.233613 BRANCH=flashlink-macos COMMIT="$revision"
SOURCE_DATE_EPOCH=$(git -C "$src" show -s --format=%ct "$revision")
export SOURCE_DATE_EPOCH

brew_prefix=$(brew --prefix 2>/dev/null || echo /opt/homebrew)
cmake -S "$src" -B "$build" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_DEPLOYMENT_TARGET=14.2 \
    -DCMAKE_PREFIX_PATH="$brew_prefix;$brew_prefix/opt/openssl@3" \
    -DOPENSSL_ROOT_DIR="$brew_prefix/opt/openssl@3" \
    -DBUILD_DOCS=OFF \
    -DBUILD_TESTS=OFF \
    -DSUNSHINE_ENABLE_TRAY=OFF \
    -DSUNSHINE_PUBLISHER_NAME=FlashLink \
    -DSUNSHINE_PUBLISHER_ISSUE_URL=https://github.com/RicardoMin/FlashLink/issues
cmake --build "$build" --target sunshine --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-$(sysctl -n hw.ncpu)}"

mkdir -p "$work/engine"
cp "$build/sunshine" "$work/engine/FlashLinkStream"
cp "$src/LICENSE" "$work/engine/Sunshine-LICENSE"
chmod +x "$work/engine/FlashLinkStream"
echo "Built macOS streaming engine at $work/engine/FlashLinkStream"
