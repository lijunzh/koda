#!/usr/bin/env bash
# Fails when a Linux binary needs a newer system than the manual says
# (docs/src/installation.md): newer versions of the C or C++ library than these.
set -euo pipefail

# Ubuntu 24.04's, which the release builds on. Raise them with the manual and with the image in release.yml.
GLIBC=${GLIBC:-2.39}
GLIBCXX=${GLIBCXX:-3.4.33}

binary=${1:?usage: scripts/check_glibc.sh BINARY}
symbols=$(objdump -T "$binary")

check() { # NAME HIGHEST
  local needs
  # koda-logs has none of C++'s, and then grep fails.
  needs=$(grep -oE "\b$1_[0-9]+(\.[0-9]+)+" <<<"$symbols" | sed "s/^$1_//" | sort -Vu | tail -1 || true)
  if [ -z "$needs" ]; then
    echo "$binary needs no $1"
  elif [ "$(printf '%s\n' "$needs" "$2" | sort -V | tail -1)" != "$2" ]; then
    echo "::error::$binary needs $1 $needs; the manual says that $2 is enough" >&2
    exit 1
  else
    echo "✅ $binary needs $1 $needs, and $2 is what the manual says"
  fi
}

check GLIBC "$GLIBC"
check GLIBCXX "$GLIBCXX"
