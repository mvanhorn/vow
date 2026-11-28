#!/usr/bin/env bash
# Checks one packaged platform archive the way a consumer uses it:
#   1. compiles the shipped header as strict C11 and as C++17,
#   2. links tests/c/smoke.c against the archive with -L<package dir> and
#      only the shipped native-static-libs.txt flags, so an unresolved
#      symbol or a missing system or import library fails,
#   3. runs the program when the runner can execute the target.
# Usage: tests/c/link-smoke.sh <package-dir> <rust-target>
set -euo pipefail

pkg=$1
target=$2
here=$(cd "$(dirname "$0")" && pwd)
out=$(mktemp -d)
flags=$(cat "$pkg/native-static-libs.txt")
case "$flags" in
  *$'\e'*) echo "native-static-libs.txt contains escape codes: $flags" >&2; exit 1 ;;
esac
arch=${target%%-*}
host=$(uname -m)
exe=smoke
run=no

case "$target" in
  *-unknown-linux-*)
    abi=${target##*-}
    cc=(zig cc -target "$arch-linux-$abi")
    cxx=(zig c++ -target "$arch-linux-$abi")
    [ "$arch" = "$host" ] && run=yes
    ;;
  *-apple-darwin)
    darch=$arch
    [ "$arch" = aarch64 ] && darch=arm64
    cc=(clang -target "$darch-apple-macos11")
    cxx=(clang++ -target "$darch-apple-macos11")
    if [ "$darch" = "$host" ]; then
      run=yes
    elif [ "$darch" = x86_64 ] && arch -x86_64 /usr/bin/true 2>/dev/null; then
      run=rosetta
    fi
    ;;
  *-pc-windows-gnullvm)
    cc=("$arch-w64-mingw32-clang")
    cxx=("$arch-w64-mingw32-clang++")
    exe=smoke.exe
    [ "$arch" = "$host" ] && run=yes
    ;;
  *) echo "unknown target $target" >&2; exit 1 ;;
esac

strict=(-Wall -Wextra -Werror -pedantic)
# A translation unit that only includes the header, compiled as each
# language (zig cc does not take a bare header with -fsyntax-only).
printf '#include "vow_platform.h"\nint vow_header_check;\n' > "$out/h.c"
cp "$out/h.c" "$out/h.cpp"
"${cc[@]}" -std=c11 "${strict[@]}" -I"$pkg/include" -c "$out/h.c" -o "$out/h_c.o"
"${cxx[@]}" -std=c++17 "${strict[@]}" -I"$pkg/include" -c "$out/h.cpp" -o "$out/h_cpp.o"
echo "header: strict C11 and C++17 ok"

# shellcheck disable=SC2086 # the flags are a word list by design
"${cc[@]}" -std=c11 "${strict[@]}" -I"$pkg/include" "$here/smoke.c" \
  "$pkg/libvow_platform.a" -L"$pkg" $flags -o "$out/$exe"
echo "link: ok ($flags)"

# shellcheck disable=SC2086
"${cc[@]}" -std=c11 -O0 -I"$pkg/include" "$here/overflow.c" \
  "$pkg/libvow_platform.a" -L"$pkg" $flags -o "$out/overflow$( [ "$exe" = smoke.exe ] && echo .exe)"

prefix=()
case "$run" in
  yes) ;;
  rosetta) prefix=(arch -x86_64) ;;
  *) echo "run: skipped, $host runner cannot execute $target"; exit 0 ;;
esac
(cd "$out" && ${prefix[@]+"${prefix[@]}"} "./$exe")
# The guard handler turns an overflow into the panic report and exit 101.
set +e
(cd "$out" && ${prefix[@]+"${prefix[@]}"} ./overflow) 2> "$out/overflow.err"
code=$?
set -e
if [ "$code" != 101 ] || ! grep -q '^panic: stack overflow$' "$out/overflow.err"; then
  echo "overflow: exit $code, stderr: $(cat "$out/overflow.err")" >&2
  exit 1
fi
echo "overflow: ok"
