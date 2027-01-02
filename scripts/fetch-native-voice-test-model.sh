#!/usr/bin/env bash
# Provision the immutable TinyASR model fixture for explicit hosted tests.
# This is explicit test setup, never an inference-time download path.
# Re-establish the compressed pin on every invocation: neither a TZF header
# nor an arbitrary nonempty ONNX file authenticates an existing raw cache.
set -euo pipefail

# Sourcing defines helpers only, so CI can check its tools before compiling.
verify_sha256() {
  local file=$1 expected=$2 actual
  # Hash bytes, not filenames: Windows backslashes escape sha256sum output.
  # Reopen the input for fallback in case the first tool consumed it.
  actual=$( (sha256sum < "$file" 2>/dev/null || shasum -a 256 < "$file") | cut -d' ' -f1) || return 1
  [[ "$actual" == "$expected" ]] || { echo "$file checksum mismatch" >&2; return 1; }
  printf '%s: OK\n' "$file"
}

# These helpers may be called conditionally: do not rely on errexit.
fetch_extract() {
  local compressed=$1 raw=$2 bytes=$3 sha=$4 url=$5
  local archive="$dir/$compressed.part"
  local output="$dir/$raw.part"
  curl --fail --silent --show-error --location --retry 3 --max-time 180 -o "$archive" "$url" || return $?
  local actual_size
  actual_size=$(wc -c < "$archive") || return $?
  actual_size=${actual_size//[[:space:]]/}
  [[ "$actual_size" == "$bytes" ]] || { echo "$compressed size mismatch" >&2; return 1; }
  (cd -- "$dir" && verify_sha256 "$compressed.part" "$sha") || return $?
  gzip -t -- "$archive" || return $?
  gzip -dc -- "$archive" > "$output" || return $?
  [[ -s "$output" ]] || { echo "$raw extracted empty" >&2; return 1; }
  if [[ "$raw" == *.tzf ]]; then
    # Match the pinned runtime's accepted TZF family; do not assume that its
    # v10 API requires a TZF3 file. The full gzip hash above pins the bytes.
    local header
    header=$(head -c 4 "$output") || return $?
    case "$header" in
      TZF[1-7]) ;;
      *) echo "$raw has an unsupported TinyASR header" >&2; return 1 ;;
    esac
  fi
  mv -f -- "$output" "$dir/$raw" || return $?
  rm -f -- "$archive" || return $?
}

main() {
  local dir=${1:?destination directory required}
  mkdir -p -- "$dir" || return $?
  local revision=688bb321efd4609a4ff1378647faba0a6ce4e48e
  local base="https://huggingface.co/TelegramMessenger/TinyASR/resolve/$revision/models"
  fetch_extract en-ru-uk.tzf.gz en-ru-uk.tzf 33400935 5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53 "$base/en-ru-uk.tzf.gz" || return $?
  fetch_extract silero_vad.onnx.gz silero_vad.onnx 1936861 4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13 "$base/silero_vad.onnx.gz" || return $?
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main "$@"
fi
