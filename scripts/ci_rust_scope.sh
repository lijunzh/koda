#!/usr/bin/env bash
# Whether a CI job that builds or tests the Rust workspace has anything to do:
# writes run=true or run=false to $GITHUB_OUTPUT.
#
# On a pull request whose every change is in files no Rust build or test
# reads (the desktop app, its pages in the manual, the changelog and the
# README), the Rust jobs have nothing to check, and skip their steps. They
# still run and report, as `audit` does, so `CI required` sees them pass.
# Every other event (main, nightly, a release) always runs them.
#
# The manual's other pages count: tests compare many of them with the code. So does
# the app's icon, which the program that reads the Mac's apps has too, and which its
# signature covers (koda-server/build.rs).
set -euo pipefail

out=${GITHUB_OUTPUT:-/dev/stdout}
if [ "${EVENT:-}" != "pull_request" ]; then
  echo "run=true" >> "$out"
  exit 0
fi
# Fail closed: without the test-merge commit, HEAD^1 would be the PR's own
# previous commit and the diff would shrink.
if ! git rev-parse --verify --quiet 'HEAD^2' > /dev/null; then
  echo "::error::Expected the pull_request test-merge commit at HEAD (two parents)."
  exit 1
fi
changed=$(git diff --name-only --no-renames 'HEAD^1' HEAD)
changed=$(printf '%s\n' "$changed" | sed 's|^apps/desktop/assets/Assets\.car$|koda-server/mac/Assets.car|')
# grep exits with 1 when nothing is left, and with 2 on an error.
rust=$(printf '%s\n' "$changed" | grep -vE '^(apps/desktop/.*|docs/src/desktop-[a-z]+\.md|CHANGELOG\.md|README\.md)$' || [ $? -eq 1 ])
if [ -n "$changed" ] && [ -z "$rust" ]; then
  echo "::notice title=Rust skipped::Nothing a Rust build or test reads changed; main and the nightly run test the workspace."
  echo "run=false" >> "$out"
else
  echo "run=true" >> "$out"
fi
