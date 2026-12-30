#!/bin/sh
# Regression test for release SHA256SUMS normalization (issue #90):
# a Windows-generated CRLF .sha256 sidecar combined with Unix LF sidecars must
# produce an LF-only SHA256SUMS manifest that verifies cleanly with shasum/sha256sum.
set -eu

work="$(mktemp -d "${TMPDIR:-/tmp}/runx-sha256sums-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT HUP INT TERM

printf 'linux\n' > "$work/runx-linux-x64.tar.gz"
printf 'windows\n' > "$work/runx-windows-x64.zip"

if command -v sha256sum >/dev/null 2>&1; then
  hash_cmd="sha256sum"
  check_cmd="sha256sum -c"
elif command -v shasum >/dev/null 2>&1; then
  hash_cmd="shasum -a 256"
  check_cmd="shasum -a 256 -c"
else
  echo "test-sha256sums: neither sha256sum nor shasum found" >&2
  exit 1
fi

(
  cd "$work"
  $hash_cmd runx-linux-x64.tar.gz > runx-linux-x64.tar.gz.sha256
  win_hash="$($hash_cmd runx-windows-x64.zip | awk '{print $1}')"
  # Simulate PowerShell Out-File CRLF sidecar
  printf '%s  runx-windows-x64.zip\r\n' "$win_hash" > runx-windows-x64.zip.sha256

  # Mirror the combine step from .github/workflows/release.yml
  cat *.sha256 | tr -d '\r' | sort > SHA256SUMS

  cr="$(printf '\r')"
  if grep -F "$cr" SHA256SUMS >/dev/null 2>&1; then
    echo "test-sha256sums: SHA256SUMS still contains CR characters" >&2
    exit 1
  fi

  $check_cmd SHA256SUMS >/dev/null
)
