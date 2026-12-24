#!/usr/bin/env bash
# Move the toolchain pin to the newest stable Rust, as the weekly
# rust-bump workflow does: rust-toolchain.toml's channel and the workspace's
# rust-version (every workflow reads the pin; ci.yml's "Check toolchain
# pin" keeps it so). Prints the new version, or nothing when the pin is
# already the newest. Takes the newest from rust-lang's own channel file,
# or from $LATEST (for a test).
set -euo pipefail
cd "$(dirname "$0")/.."

pinned=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
latest=${LATEST:-$(curl -fsSL https://static.rust-lang.org/dist/channel-rust-stable.toml |
  awk '/^\[pkg\.rustc\]/ { f = 1; next } f && /^version = / { print; f = 0 }' |
  sed -E 's/^version = "([0-9]+\.[0-9]+\.[0-9]+).*/\1/')}

if ! [[ $latest =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "rust_bump: couldn't read the newest stable Rust (got '$latest')" >&2
  exit 1
fi
# Only forward: a pin ahead of what the channel file says stays.
newest=$(printf '%s\n%s\n' "$pinned" "$latest" | sort -V | tail -1)
if [[ $newest == "$pinned" ]]; then
  exit 0
fi

sed -i.bak "s/^channel = \".*\"$/channel = \"$latest\"/" rust-toolchain.toml
sed -i.bak "s/^rust-version = \".*\"$/rust-version = \"$latest\"/" Cargo.toml
rm -f rust-toolchain.toml.bak Cargo.toml.bak
echo "$latest"
