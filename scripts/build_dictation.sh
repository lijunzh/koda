#!/usr/bin/env bash
# Builds `koda-dictation` as the releases have it: for every Apple Silicon Mac, where
# whisper.cpp's own build is for the Mac and the macOS that it runs on.
set -euo pipefail

target=aarch64-apple-darwin
oldest=13.3
cd "$(dirname "$0")/.."

# Cargo doesn't build whisper.cpp again for these settings alone.
cargo clean --release --locked --target "$target" -p whisper-rs-sys
MACOSX_DEPLOYMENT_TARGET=$oldest GGML_NATIVE=OFF \
  cargo build --release --locked --target "$target" -p koda-dictation

program=${CARGO_TARGET_DIR:-target}/$target/release/koda-dictation
needs=$(otool -l "$program" | awk '$1 == "minos" { print $2; exit }')
if [ "$needs" != "$oldest" ]; then
  echo "::error::$program needs macOS $needs, not $oldest" >&2
  exit 1
fi
# Whatever isn't macOS's own would be missing on another Mac.
if others=$(otool -L "$program" | tail -n +2 | grep -v '^[[:space:]]*/\(usr/lib\|System\)/'); then
  echo "::error::$program needs libraries that a Mac doesn't have: $others" >&2
  exit 1
fi
echo "✅ $program runs on macOS $oldest and later"
