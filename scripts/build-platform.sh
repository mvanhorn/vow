#!/usr/bin/env bash
# Builds the runtime platform library for one target (the host by default)
# where `vow build` finds it in a development checkout, and records the
# system libraries it links against in native-static-libs.txt next to it.
# Usage: scripts/build-platform.sh [<rust-target>]
set -euo pipefail
cd "$(dirname "$0")/../runtime/platform"
target=${1:-}
args=(--locked --release)
dir=target/release
if [ -n "$target" ]; then
  args+=(--target "$target")
  dir="target/$target/release"
fi
log=$(mktemp)
RUSTFLAGS="${RUSTFLAGS:-} --print native-static-libs" CARGO_TERM_COLOR=never \
  cargo build "${args[@]}" 2> "$log" || { cat "$log"; exit 1; }
grep -o 'native-static-libs: .*' "$log" | head -1 \
  | sed -e 's/^native-static-libs: //' -e 's/\x1b\[[0-9;]*m//g' -e 's/[[:space:]]*$//' \
  > "$dir/native-static-libs.txt"
rm -f "$log"
test -s "$dir/native-static-libs.txt"
echo "$dir: $(cat "$dir/native-static-libs.txt")"
