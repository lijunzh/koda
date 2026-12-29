#!/usr/bin/env bash
# Copies the license of everything built into `koda` to the folder given, as the
# release archives carry them (`NOTICE`), and fails when one is missing.
set -euo pipefail

out=${1:?usage: scripts/collect_licenses.sh FOLDER}
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$out"

put() { # FILE NAME
  if [ ! -s "$1" ]; then
    echo "::error::no license at $1, which NOTICE says the archives carry" >&2
    exit 1
  fi
  cp "$1" "$out/$2"
}

# Codex's, for the files that come from it.
for file in "$root"/LICENSES/*; do
  put "$file" "$(basename "$file")"
done

# The programs and libraries in koda-search. The list is by hand, so that one
# whose license moves or is new fails here, and not in a release.
vendor=$root/koda-search/vendor
put "$vendor/ugrep/LICENSE.txt" ugrep-LICENSE.txt
put "$vendor/bfs/LICENSE" bfs-LICENSE
put "$vendor/pcre2/LICENCE.md" pcre2-LICENCE.md
put "$vendor/pcre2/deps/sljit/LICENSE" sljit-LICENSE
put "$vendor/oniguruma/COPYING" oniguruma-COPYING
put "$vendor/brotli/LICENSE" brotli-LICENSE
for folder in "$vendor"/*/; do
  name=$(basename "$folder")
  compgen -G "$out/$name-*" >/dev/null || {
    echo "::error::koda-search/vendor/$name has no license in $0" >&2
    exit 1
  }
done

# The C libraries of four crates, from the versions that Cargo.lock names.
metadata=$(cd "$root" && cargo metadata --format-version 1 --locked)
library() { # CRATE FILE NAME
  local manifests manifest
  manifests=$(jq -r --arg crate "$1" '.packages[] | select(.name == $crate) | .manifest_path' <<<"$metadata")
  while read -r manifest; do
    put "$(dirname "${manifest:-/none/$1}")/$2" "$3"
  done <<<"$manifests"
}
library libz-sys src/zlib/LICENSE zlib-LICENSE
library bzip2-sys bzip2-1.0.8/LICENSE bzip2-LICENSE
library zstd-sys zstd/LICENSE zstd-LICENSE
# In koda-dictation.
library whisper-rs-sys whisper.cpp/LICENSE whisper.cpp-LICENSE

echo "✅ The licenses are in $out"
