#!/usr/bin/env bash
# Builds the runtime platform library for one target (by default the
# host's Vow target: musl on Linux, spec 18.8) where `vow build` finds it in
# a development checkout, and records the system libraries it links against
# in native-static-libs.txt next to it.
# Usage: scripts/build-platform.sh [<rust-target>]
# VOW_CARGO_BUILD=zigbuild builds with cargo-zigbuild, zig as the C compiler.
set -euo pipefail
cd "$(dirname "$0")/../runtime/platform"
target=${1:-$(rustc -vV | sed -n 's/^host: //p' | sed -e 's/-linux-gnu$/-linux-musl/' -e 's/-windows-msvc$/-windows-gnullvm/')}
args=(--locked --release --target "$target")
# The link line declares macOS 11 (native.rs), so the C objects ring builds
# must not ask for newer.
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
dir="target/$target/release"
log=$(mktemp)
RUSTFLAGS="${RUSTFLAGS:-} --print native-static-libs" CARGO_TERM_COLOR=never \
  cargo "${VOW_CARGO_BUILD:-build}" "${args[@]}" 2> "$log" || { cat "$log"; exit 1; }
grep -o 'native-static-libs: .*' "$log" | head -1 \
  | sed -e 's/^native-static-libs: //' -e 's/\x1b\[[0-9;]*m//g' -e 's/[[:space:]]*$//' \
  > "$dir/native-static-libs.txt"
rm -f "$log"
test -s "$dir/native-static-libs.txt"
# Import libraries a dependency links from its own crate (ring uses
# windows-sys 0.52 on aarch64 Windows, which needs libwindows.0.52.0.a) are
# not system libraries: ship them next to the archive.
for flag in $(cat "$dir/native-static-libs.txt"); do
  name="${flag#-l}"
  [ "$name" = "$flag" ] && continue
  found="$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path "*/windows_${target%%-*}_gnullvm-*/lib/lib${name}.a" 2>/dev/null | head -1)"
  if [ -n "$found" ]; then cp "$found" "$dir/"; fi
done
echo "$dir: $(cat "$dir/native-static-libs.txt")"
