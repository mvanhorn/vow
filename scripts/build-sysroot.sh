#!/usr/bin/env bash
# Assembles the link sysroot for one target (by default the host's Vow
# target, as for build-platform.sh) next to
# its runtime platform library, where `vow build` finds it in a development
# checkout, and copies the bundled LLD (the rust-lld of the Rust
# toolchain) to runtime/platform/target/bin. A release archive ships the
# same files under <prefix>/lib/vow (KTD6, plan U15).
#
# Usage: scripts/build-sysroot.sh [<target>] [<package dir>]
#
# Sources:
#   *-linux-musl     the self-contained musl objects of Rust's rust-std
#                    and LLVM libunwind from its rust-src component, built
#                    with zig 0.16.0 for the same musl target
#   *-linux-gnu      glibc 2.36 and libgcc_s from Debian 12, fetched from
#                    snapshot.debian.org by content hash
#   *-apple-darwin   the libSystem text stub zig 0.16.0 ships (zig on PATH)
#   *-windows-gnullvm the mingw-w64 CRT and import libraries, LLVM libunwind
#                    and compiler-rt of llvm-mingw 20261117 ($LLVM_MINGW_DIR;
#                    CI checks the release archive's sha256 before use)
#   rust-lld         the toolchain running this script; CI uses current
#                    stable, so the linker version follows it
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
host="$(rustc -vV | sed -n 's/^host: //p')"
target="${1:-$(echo "$host" | sed -e 's/-linux-gnu$/-linux-musl/' -e 's/-windows-msvc$/-windows-gnullvm/')}"
pkg="${2:-$root/runtime/platform/target/$target/release}"
cache="${VOW_SYSROOT_CACHE:-$root/runtime/platform/target/sysroot-cache}"
out="$pkg/sysroot"
rm -rf "$out"
mkdir -p "$out" "$cache"
cache="$(cd "$cache" && pwd)"
out="$(cd "$out" && pwd)"
sysroot="$(rustc --print sysroot)"
if command -v cygpath > /dev/null; then sysroot="$(cygpath -u "$sysroot")"; fi
rustlib="$sysroot/lib/rustlib"
arch="${target%%-*}"

# The bundled linker.
bin="$root/runtime/platform/target/bin"
mkdir -p "$bin"
exe=""
case "$host" in *windows*) exe=".exe" ;; esac
cp "$rustlib/$host/bin/rust-lld$exe" "$bin/rust-lld$exe"
# rust-lld may load the toolchain's shared LLVM library (Linux, and macOS
# on newer toolchains); it ships beside the linker, and vow points the
# loader at that directory.
for l in "$sysroot"/lib/libLLVM*.so* "$sysroot"/lib/libLLVM*.dylib; do
  [ -f "$l" ] && cp "$l" "$bin/"
done

fetch() { # <url> <sha256> <file>
  local f="$cache/$3"
  if [ ! -f "$f" ]; then
    curl -fsSL --retry 3 -o "$f.part" "$1"
    mv "$f.part" "$f"
  fi
  local got
  got="$( (sha256sum "$f" 2>/dev/null || shasum -a 256 "$f") | cut -d' ' -f1)"
  if [ "$got" != "$2" ]; then
    echo "checksum mismatch for $3: $got" >&2
    rm -f "$f"
    exit 1
  fi
}

# Extracts the data archive of a .deb into $out.
undeb() {
  local tmp
  tmp="$(mktemp -d)"
  (cd "$tmp" && ar x "$1" && tar xf data.tar.*)
  for d in lib lib64 usr/lib; do
    if [ -d "$tmp/$d" ]; then
      mkdir -p "$out/$d"
      cp -R "$tmp/$d/." "$out/$d/"
    fi
  done
  rm -rf "$tmp"
}

case "$target" in
  *-linux-musl)
    sc="$rustlib/$target/lib/self-contained"
    [ -d "$sc" ] || { echo "run: rustup target add $target" >&2; exit 1; }
    for f in crt1.o crti.o crtn.o crtbegin.o crtend.o libc.a; do
      cp "$sc/$f" "$out/"
    done
    # Keep CFI, assertions and debug logging. Size-optimize the unwinder
    # independently of the code it unwinds and garbage-collect unused routines.
    unwind="$rustlib/src/rust/src/llvm-project/libunwind"
    [ -d "$unwind/src" ] || { echo "install libunwind sources with: rustup component add rust-src" >&2; exit 1; }
    cp "$unwind/LICENSE.TXT" "$out/libunwind-LICENSE.txt"
    (
      objs="$(mktemp -d)"
      trap 'rm -rf "$objs"' EXIT
      for unit in libunwind.cpp UnwindLevel1.c UnwindLevel1-gcc-ext.c UnwindRegistersSave.S UnwindRegistersRestore.S; do
        case "$unit" in
          *.cpp) set -- -std=c++17 -fno-exceptions -fno-rtti ;;
          *) set -- ;;
        esac
        zig cc -target "$arch-linux-musl" -Oz -UNDEBUG -fPIC -ffunction-sections -fdata-sections \
          -funwind-tables -D_LIBUNWIND_IS_NATIVE_ONLY -D_GNU_SOURCE -I"$unwind/include" -I"$unwind/src" \
          "$@" -c "$unwind/src/$unit" -o "$objs/$unit.o"
      done
      zig ar rcs "$out/libunwind.a" "$objs"/*.o
    )
    ;;
  *-linux-gnu)
    snap=https://snapshot.debian.org/file
    if [ "$arch" = x86_64 ]; then
      multi=x86_64-linux-gnu
      debs=(
        "ca8cb1523b871f5a9f025bc0b39f54870e8b8c8d 3d8072c73b017e907bbf44b7db870687888a991961d74f1ecbba6b9458f32a2c libc6_amd64.deb"
        "19265d0c0d0219c8813a6f63be5c2f86d69e0537 1c07eaab8aeb1c8d18c14ff16e2e5ccc8135d51e0d8926cc1c50db5b98e4aa33 libc6-dev_amd64.deb"
        "6a76e33d4c6509ea61bf49a13029092d72215890 f3d1d48c0599aea85b7f2077a01d285badc42998c1a1e7473935d5cf995c8141 libgcc-s1_amd64.deb"
      )
    else
      multi=aarch64-linux-gnu
      debs=(
        "a9c23cf9cb43826c575f2a77abd67c8086e4af92 03c3909c47a6df9f6f05357474efefca9bc30212069135a7c354fa78a1ec2415 libc6_arm64.deb"
        "cb5cd5166963a703cab607945b057cd597e3192c 337e7726f32e2b7f9399f44b2393a3b31b2f0a4813b0c40b856471882bb97d77 libc6-dev_arm64.deb"
        "144808acc6820e20f580a94419256f83f3991135 6fce2268d8f3152a4e84634f5a24133d3c62903b2f9b11b9c59235cbbc1b23a8 libgcc-s1_arm64.deb"
      )
    fi
    for d in "${debs[@]}"; do
      read -r hash sum name <<< "$d"
      fetch "$snap/$hash" "$sum" "$name"
      undeb "$cache/$name"
    done
    # Symlinks become copies, resolved inside the sysroot (Debian's point
    # at absolute paths), so the tree survives CI artifacts and Windows.
    find "$out" -type l | while read -r l; do
      t="$(readlink "$l")"
      case "$t" in /*) t="$out$t" ;; *) t="$(dirname "$l")/$t" ;; esac
      rm "$l"
      cp "$t" "$l"
    done
    # Only what linking needs: no gconv modules, audit or debug files.
    rm -rf "$out/usr/lib/$multi/gconv" "$out/usr/lib/$multi/audit" "$out/usr/lib/$multi"/*.a.dbg
    # -lgcc_s needs the development name of the runtime library.
    cp "$out/lib/$multi/libgcc_s.so.1" "$out/usr/lib/$multi/libgcc_s.so"
    ;;
  *-apple-darwin)
    # zig's lib directory: next to the binary in a release archive, under
    # lib/zig in a package manager's layout.
    zbin="$(command -v zig || true)"
    [ -n "$zbin" ] || { echo "zig 0.16.0 must be on PATH for the libSystem stub" >&2; exit 1; }
    zdir="$(cd "$(dirname "$zbin")" && pwd -P)"
    if [ -L "$zbin" ]; then
      zdir="$(cd "$(dirname "$zbin")" && cd "$(dirname "$(readlink "$zbin")")" && pwd -P)"
    fi
    tbd=""
    for c in "$zdir/lib/libc/darwin/libSystem.tbd" "$zdir/../lib/zig/libc/darwin/libSystem.tbd" \
      "$zdir/lib/zig/libc/darwin/libSystem.tbd"; do
      if [ -f "$c" ]; then tbd="$c"; break; fi
    done
    [ -n "$tbd" ] || { echo "no libc/darwin/libSystem.tbd in zig's lib directory under $zdir" >&2; exit 1; }
    # Record the SDK that supplied the stub, including for cross builds
    # on hosts without Xcode. macOS uses this separately from the minimum
    # deployment target when selecting runtime compatibility behavior.
    header="$(dirname "$tbd")/../include/any-darwin-any/AvailabilityInternal.h"
    sdk="$(awk '$2 == "__MAC_OS_X_VERSION_MAX_ALLOWED" && $3 ~ /^__MAC_[0-9]+(_[0-9]+)+$/ {
      sub(/^__MAC_/, "", $3); gsub(/_/, ".", $3); print $3; exit
    }' "$header")"
    [ -n "$sdk" ] || { echo "no macOS SDK version in $header" >&2; exit 1; }
    echo "$sdk" > "$out/macos-sdk-version"
    mkdir -p "$out/usr/lib"
    # The stub lists arm64e; Vow emits plain arm64, which links against
    # the same libSystem.
    sed 's/arm64e-macos/arm64-macos, arm64e-macos/g' "$tbd" > "$out/usr/lib/libSystem.tbd"
    ;;
  *-windows-gnullvm)
    mingw="${LLVM_MINGW_DIR:-}"
    if [ -z "$mingw" ]; then
      echo "set LLVM_MINGW_DIR to an extracted llvm-mingw 20261117 release" >&2
      exit 1
    fi
    lib="$mingw/$arch-w64-mingw32/lib"
    # The CRT and the libraries `vow build` always links, then every system
    # library the platform package asks for.
    names="mingw32 mingwex moldname msvcrt unwind advapi32 shell32 user32 kernel32"
    for flag in $(cat "$pkg/native-static-libs.txt" 2>/dev/null); do
      case "$flag" in -l*) names="$names ${flag#-l}" ;; esac
    done
    cp "$lib/crt2.o" "$lib/crtbegin.o" "$lib/crtend.o" "$out/"
    for n in $names; do
      if [ -f "$lib/lib$n.a" ]; then
        cp "$lib/lib$n.a" "$out/"
      elif [ ! -f "$pkg/lib$n.a" ]; then
        echo "llvm-mingw has no lib$n.a" >&2
        exit 1
      fi
    done
    rt="$(find "$mingw/lib/clang" -name "libclang_rt.builtins-$arch.a" | head -1)"
    cp "$rt" "$out/libclang_rt.builtins.a"
    ;;
  *)
    echo "unknown target $target" >&2
    exit 1
    ;;
esac
echo "$out: $(du -sh "$out" | cut -f1)"
