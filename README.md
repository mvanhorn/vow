# Vow

Vow is a statically typed, compiled language for code that agents write, read and change. The goal is for it to beat both Rust and Go on every measured vector, from agent success and compile-time bug catching to build time, runtime speed and memory, in a language small enough to learn from one document.

This repository is being rebuilt. The first version, a compiler that emitted C, proved the core ideas: value semantics instead of a borrow checker, effects in signatures, contracts on by default, exhaustive `match`, and diagnostics as data. That code is preserved at the tag [`v0-prototype`](https://github.com/mvanhorn/vow/tree/v0-prototype), along with its README results, agent eval and benchmarks.

The rebuild starts from a written specification and a conformance suite, and adds what the prototype lacked: interfaces with associated types, structured concurrency, effect handlers with test fakes, packages with per-dependency effect policy, C interop, two native backends, and Windows support.

## Status

| Part | State |
| --- | --- |
| Specification | [spec/](spec/README.md): 18 chapters, written ahead of the compiler |
| Conformance suite | [conformance/](conformance/README.md): tests for every chapter, with a runner |
| Compiler | `vow --version` only; every other command reports that it is not implemented yet |
| Parity with Rust and Go | [PARITY.md](PARITY.md): every capability in scope, evidence links still empty |
| Scorecard against Rust and Go | [scorecard/metrics.toml](scorecard/metrics.toml): 16 vectors, each with a metric, workload and win rule frozen before Vow is measured; [SCORECARD.md](SCORECARD.md) is generated and shows 0 of 16 won so far |

Every conformance test is currently listed in `conformance/expected-fail.toml`. As each part of the compiler lands, its chapters come off that list.

## Layout

| Path | Holds |
| --- | --- |
| `compiler/vow_cli/` | the `vow` command |
| `compiler/vow_test/` | the conformance runner, `vow-conformance` |
| `spec/` | the language specification |
| `conformance/` | the conformance suite and `expected-fail.toml` |
| `docs/plans/` | design plans |
| `PARITY.md` | capabilities compared with Rust and Go |
| `scorecard/` | the scorecard's frozen metric definitions, and development baselines in `scorecard/baseline/` |
| `scripts/` | platform library and sysroot builds, and the cross-compile smoke check |
| `SCORECARD.md` | the generated scorecard |

## Building and testing

Needs a stable Rust toolchain (1.85 or later).

```
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
target/debug/vow --version
target/debug/vow-conformance
```

Native builds (`vow run`, `vow build`, the Cranelift conformance target) also need the runtime platform library, its link sysroot and the bundled linker. Build them once per target:

```
scripts/build-platform.sh [<target>]   # runtime/platform/target/<target>/release
scripts/build-sysroot.sh [<target>]    # its sysroot/, and target/bin/rust-lld
```

The target defaults to the host's: `*-unknown-linux-musl` on Linux, `*-apple-darwin` on macOS, `*-pc-windows-gnullvm` on Windows. Building the platform library needs a C compiler for that target (musl-gcc on Linux, llvm-mingw on Windows, or `VOW_CARGO_BUILD=zigbuild` with cargo-zigbuild). The sysroot script needs zig 0.16.0 for macOS and Linux musl targets. For musl, install the matching unwind library sources with `rustup component add rust-src`. Windows targets need `LLVM_MINGW_DIR`. After that, `vow build --target <triple>` works for any of the eight targets from any host.

CI runs the same steps on Linux, macOS and Windows, and the Cross workflow builds all eight targets on each and runs them.

## Updating expected failures

`conformance/expected-fail.toml` lists, per target (`cranelift`, `llvm`, `check`, `fmt`), the spec sections and tests that may fail. The conformance run fails on any unexpected failure and on any listed test that passes. When a change makes tests pass, remove their section or test entries in the same change; when a section is mostly working, replace the section entry with the ids of the tests that still fail. See [conformance/README.md](conformance/README.md) for the format.
