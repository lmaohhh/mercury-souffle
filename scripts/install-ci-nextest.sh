#!/usr/bin/env bash
# Identical checksum-pinned test runner on build and execution machines.
set -euo pipefail
if [[ "$RUNNER_OS" == Windows ]]; then
  target=x86_64-pc-windows-msvc
  digest=f87b8ed439cdcee1a9d623a9535babf964ab02854904c8a25380d8bded267b40
  binary=cargo-nextest.exe
else
  test "$RUNNER_OS" = Linux
  target=x86_64-unknown-linux-gnu
  digest=4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31
  binary=cargo-nextest
fi
temp_root="$RUNNER_TEMP"
if [[ "$RUNNER_OS" == Windows ]]; then temp_root="$(cygpath -u "$RUNNER_TEMP")"; fi
archive="$temp_root/mercury-nextest.tar.gz"
install="$temp_root/mercury-nextest"
curl -fsSL --retry 3 --max-time 120 "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-0.9.154/cargo-nextest-0.9.154-$target.tar.gz" -o "$archive"
printf '%s  %s\n' "$digest" "$archive" | sha256sum -c -
mkdir -p "$install"
tar -xzf "$archive" -C "$install" "$binary"
"$install/$binary" nextest --version
if [[ "$RUNNER_OS" == Windows ]]; then cygpath -w "$install" >> "$GITHUB_PATH"; else echo "$install" >> "$GITHUB_PATH"; fi
