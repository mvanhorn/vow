#!/bin/sh
# task.sh build <lang> <bench> <release|debug>   fresh rebuild of a cache-busted copy
# task.sh run   <lang> <bench>                   run the prebuilt release binary
set -e
BENCH=$(cd "$(dirname "$0")/.." && pwd)
H=$(cd "$(dirname "$0")" && pwd)
OUT=$H/out
mode=$1; lang=$2; b=$3; opt=${4:-release}
case $lang in vow) ext=vow;; go) ext=go;; rust) ext=rs;; zig) ext=zig;; c) ext=c;; esac
if [ "$mode" = run ]; then exec "$OUT/bin/${b}_$lang"; fi
d=$OUT/build/$lang-$b-$opt; rm -rf "$d"; mkdir -p "$d"
cp "$BENCH/$b.$ext" "$d/$b.$ext"
# Unique comment so no compiler cache can reuse a previous build of this program.
printf '\n// bust %s\n' "$(python3 -c 'import time;print(time.time_ns())')" >> "$d/$b.$ext"
bin=$d/prog
cd "$d"
# Vow hashes the program without comments, so give it an empty cache per build.
export VOW_CACHE="$d/vow-cache"
case "$lang-$opt" in
  vow-release) vow build --release "$b.vow" -o "$bin" ;;
  vow-debug) vow build "$b.vow" -o "$bin" ;;
  go-*) GO111MODULE=off go build -o "$bin" "$b.go" ;;
  rust-release) rustc -O --edition 2021 "$b.rs" -o "$bin" ;;
  rust-debug) rustc --edition 2021 "$b.rs" -o "$bin" ;;
  zig-release) zig build-exe -O ReleaseFast -lc "$b.zig" -femit-bin="$bin" ;;
  zig-debug) zig build-exe -O Debug -lc "$b.zig" -femit-bin="$bin" ;;
  c-release) cc -O2 "$b.c" -o "$bin" ;;
  c-debug) cc -O0 -g "$b.c" -o "$bin" ;;
esac
echo "built $lang $b $opt"
