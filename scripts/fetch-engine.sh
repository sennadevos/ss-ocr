#!/bin/sh
# Download the pinned Cactus engine and Mirage weights into vendor/, checking SHA-256.
#
# The engine is published only as a prebuilt static library, so the build links that file
# instead of compiling the engine. Pins below match what cactus-compute 4.2.7 (the Python
# package this project used before) fetches. To move them, take the new commit and the
# digests from https://huggingface.co/Cactus-Compute/cactus/resolve/<commit>/releases/<release>/manifest.json
# and from the model repo.
set -eu

ENGINE_COMMIT=f4ab2741203a282c6e7b89983de2b5e5b2e805a8
ENGINE_RELEASE=4.1.4
WEIGHTS_COMMIT=76c1e9e53381aca8fc3843c636216c96ff220122
WEIGHTS_SHA256=4249a0f7515272ff76b9414bec17d7e7daf84b15b66c7fb4f17fce1e66f9f237

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64)
        PLATFORM=linux-x86_64
        ENGINE_SHA256=a977d506ed9545369628cfe9fbf87747d73ab766ac376d8c1c098146485327c4 ;;
    Linux-aarch64)  # digest from the release manifest; this build is untested
        PLATFORM=linux-arm64
        ENGINE_SHA256=31ee6ce7b0b1390fc8ffa6d242d2aa3cdae18b405d7d885d483cd79258016dd0 ;;
    *) echo "no pinned engine for $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

HUB="${HF_ENDPOINT:-https://huggingface.co}"
VENDOR="$(cd "$(dirname "$0")/.." && pwd)/vendor"
mkdir -p "$VENDOR"

fetch() { # url dest sha256
    if [ -f "$2" ] && [ "$(sha256sum "$2" | cut -d' ' -f1)" = "$3" ]; then
        echo "ok      $2"
        return
    fi
    echo "fetch   $2"
    curl --fail --silent --show-error --location --retry 3 --output "$2.part" "$1"
    if [ "$(sha256sum "$2.part" | cut -d' ' -f1)" != "$3" ]; then
        rm -f "$2.part"
        echo "checksum mismatch for $1" >&2
        exit 1
    fi
    mv "$2.part" "$2"
}

fetch "$HUB/Cactus-Compute/cactus/resolve/$ENGINE_COMMIT/releases/$ENGINE_RELEASE/$PLATFORM/libcactus.a" \
    "$VENDOR/libcactus.a" "$ENGINE_SHA256"
fetch "$HUB/Cactus-Compute/mirage/resolve/$WEIGHTS_COMMIT/mirage.cact" \
    "$VENDOR/mirage.cact" "$WEIGHTS_SHA256"
