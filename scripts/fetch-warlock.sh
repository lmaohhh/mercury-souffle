#!/usr/bin/env bash
set -euo pipefail

version=0.5.5
case "$(uname -s):$(uname -m)" in
  Linux:x86_64) target=linux-x86_64; sha=3da62ce5ccf75e9c4e8020566cbca590b7a084470a16fd36982607047ec0708a ;;
  Darwin:arm64) target=darwin-aarch64; sha=e297544d62d9fe4de78eb2d2eeb66e30c0fa077749f5cad43d4fb0341f8b69ed ;;
  Darwin:x86_64) target=darwin-x86_64; sha=ac61a16324809a47e16be6e37fa9663a85392d0b89b52c631e81e17be61f9a9c ;;
  MINGW*:x86_64|MSYS*:x86_64) target=windows-x86_64; sha=d7bff8d24383c7afca79727474bf0e8ee602c7d28f855834b8d94493844adf8c ;;
  *) echo 'No pinned Warlock bundle for this platform' >&2; exit 1 ;;
esac

dest=${1:?Pass an absolute output directory}
mkdir -p "$dest"
archive="$dest/warlock.zip"
curl -fsSL --retry 3 -o "$archive" \
  "https://github.com/Lokee86/warlock-toolchain/releases/download/v$version/lexicon-arcana-bundle-$version-$target.zip"
"${PYO3_PYTHON:-python3}" - "$archive" "$sha" <<'PY'
import hashlib
from pathlib import Path
import sys
from zipfile import ZipFile

archive = Path(sys.argv[1]).resolve()
with archive.open('rb') as stream:
    if hashlib.file_digest(stream, 'sha256').hexdigest() != sys.argv[2]:
        raise SystemExit('Warlock bundle checksum mismatch')
suffix = '.exe' if sys.platform == 'win32' else ''
with ZipFile(archive) as bundle:
    # Lexicon validates the bundled adapter layout even for Rust-only scans.
    for entry in bundle.infolist():
        path = Path(bundle.extract(entry, archive.parent))
        if entry.external_attr >> 16 & 0o111:
            path.chmod(0o755)
print(f"WARLOCK_MCP_TEST_EXE={archive.parent / 'bin' / ('warlock-mcp' + suffix)}")
print(f"LEXICON_ADAPTERS={archive.parent / 'adapters'}")
PY
