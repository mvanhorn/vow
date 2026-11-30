# Vow

Vow is an experimental, statically typed, compiled programming language built to test whether a language designed specifically for AI coding agents can beat Rust and Go on reliability, speed, and delivery cost.

> [!NOTE]
> Not maintained. Project abandoned on November 30, 2026 by [@mvanhorn](https://github.com/mvanhorn). Active development stopped after our frozen multi-change evaluation returned insufficient evidence of a repeatable advantage over Rust and Go. The codebase, 18-chapter specification, 868 conformance fixtures, and earlier C-emitting prototype are kept public here as a record of the experiment for anyone who wants to study, benchmark, or fork them.

## Language design in 20 lines

Vow replaces lifetimes and garbage collection with mutable value semantics backed by reference counting and copy-on-write, requires every side effect in function signatures (`uses io`, `uses fs`), checks contracts at runtime, and emits structured JSON diagnostics with machine-applicable fixes.

```vow
struct Policy {
    decide: fn(Int) -> Int,
}

fn clean(x: Int) -> Int { x }
fn report(x: Int) -> Int uses io { print("marker"); x }
fn forward(x: Int) -> Int uses io { report(x) }

// Pure: no `uses` clause. Passing `report` or `forward` into Policy
// fails at compile time with E0404, even through helper indirection.
fn classify(p: Policy, x: Int) -> Int {
    (p.decide)(x)
}

fn main() uses io {
    print(classify(Policy { decide: clean }, 7))
}
```

## Two compilers in this repository

1. `v0-prototype` (git tag [`v0-prototype`](https://github.com/mvanhorn/vow/tree/v0-prototype)): a 14,000-line Rust compiler that lowers Vow to C11 and compiles through the system C compiler. It includes `vow guide`, `vow fmt`, `vow api`, and working `json`, `fs`, `io`, `env`, `time`, `rand`, and `proc` modules.
2. `main` (current branch): a ground-up native rebuild started from a written specification and conformance suite, holding 49,449 lines of Rust and C across 10 compiler and runtime crates, 10,359 lines of conformance tests (868 files), and 2,485 lines of specification.

## Honest status on `main`

| Area | State on `main` |
| --- | --- |
| Front end | Lexer, parser, HIR, type checker, effect checker, exhaustiveness checker, JSON diagnostics, safe fix plans |
| Back ends | Reference interpreter with leak checking and Cranelift native backend |
| Cross-compilation | 8 native targets across Linux, macOS, and Windows with bundled `rust-lld` and sysroots (no system C compiler required) |
| CLI commands working | `build`, `run`, `check`, `test`, `fix`, `explain`, `api`, `query change` |
| CLI commands unbuilt | `fmt`, `guide`, package management (`add`, `release`, lockfile enforcement), LSP |
| Standard library executing | 3 of 23 modules (`prelude`, `io`, `path`). The other 20 modules in `compiler/vow_hir/std/` are declaration stubs on `main` |
| Parity with Rust and Go | 2 of 90 rows proven in [PARITY.md](PARITY.md) |
| Scorecard against Rust and Go | 0 of 16 vectors won in [SCORECARD.md](SCORECARD.md) |

## Unmerged work preserved on branches

Several large features were built and partially validated before the experiment stopped:

| Branch / PR | Contents | State |
| --- | --- | --- |
| `feat/llvm-release` (PR #18) | LLVM release backend (+10,782 lines), native panic traces, plus `fs` (#22) and `json` (#23) on its stack | Draft; fails Linux `trees` regression gate |
| `feat/structured-concurrency` (PR #20) | M:N coroutine scheduler, scoped tasks, typed channels (+1,438 lines) | Draft; unmerged |
| `bench/json-parsing` (PR #24) | Dynamic JSON parsing benchmark against Rust, Go, and Zig | Draft; lost to Rust and Go on all three OSes |
| `checkpoint/qualified-index-inference` (PR #33) | 152 stacked commits fixing soundness holes in custom `Index`, associated-type projections, and effect-polymorphic callbacks | Open; remaining callback-inference blockers |

## What the benchmarks actually showed

We evaluated Vow against Rust and Go in Docker-isolated containers with hidden grading before deciding whether to keep funding the project.

- Baseline surprise: across 340 scored attempts on 17 tasks, frontier models already scored 100% pass@1 on Rust with 0.0 failed builds per attempt (Codex) and 100% pass@1 on Rust with 0.12 failed builds per attempt (Claude Sonnet). The borrow-checker penalty that motivated an agent-first language barely appeared on current models.
- Zero-pretraining tax: models know Rust and Go cold and have seen zero lines of Vow. On multi-file persistence and audit tasks, Vow ran 1.5x to 1.85x slower and burned up to 3x as many input tokens as Rust, with one agent running `strings` on the compiler binary to discover how to parse an integer.
- Multi-change queue trial: across 12 runs of a frozen 10-change cumulative job-queue sequence (crossing a native boundary into a Python and SQLite adapter), 0 of 12 runs completed all 10 changes. On Vow's best run (6 of 10), the agent wrote valid Vow code on step 7 and missed the corresponding database lookup in the Python adapter. Semantic navigation commands recorded 5 attempts and 0 completions.
- Native performance: clean 10,000-line build and execution on PR #18 beat Rust by 18% to 47% (316 to 743 ms vs 422 to 1,413 ms) across three OSes. Incremental one-function rebuilds on macOS lost to both Rust and Go (217.6 ms vs 144.4 ms Rust and 95.0 ms Go). Dynamic JSON parsing on Linux lost 4.25x to Rust and 2x to Go (26.8 ms vs 6.3 ms Rust and 13.3 ms Go).
- The one clear semantic win: Vow's effect checker caught forbidden `stdout` and filesystem writes hidden inside helper functions and callback structs at compile time (`E0404`), while `go vet` and `clippy` both compiled the faulty controls.

## Building and running

Requires a stable Rust toolchain (1.85 or later).

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Run the compiler and conformance suite on `main`:

```sh
target/debug/vow check examples/job-queue
target/debug/vow query change --symbol main::queue::submit examples/job-queue
target/debug/vow api prelude Str
target/debug/vow-conformance
```

Native compilation (`vow run`, `vow build`, and the Cranelift conformance target) also requires building the platform library and link sysroot once for your host triple:

```sh
scripts/build-platform.sh
scripts/build-sysroot.sh
```

To inspect or run the earlier C11-emitting prototype with working `vow guide`, `fs`, and `json`:

```sh
git checkout v0-prototype
cargo build --release
./target/release/vow guide
```

## Repository layout

| Path | Contents |
| --- | --- |
| `compiler/` | Rust crates: `vow_syntax`, `vow_hir`, `vow_types`, `vow_ir`, `vow_cranelift`, `vow_diag`, `vow_db`, `vow_cli`, `vow_test` |
| `runtime/` | Platform C ABI runtime (`alloc`, `rc`, `coro`, `fs`, `net`, `tls`, `poll`, `proc`, `time`) |
| `spec/` | 18-chapter language specification |
| `conformance/` | 868 conformance fixtures and `expected-fail.toml` |
| `scorecard/` | 16 frozen metric definitions comparing Vow against Rust and Go |
| `examples/` | Multi-module persistent job queue example (`examples/job-queue`) |
| `docs/plans/` | Original design plans |
| `scripts/` | Platform library, sysroot, and cross-compile verification scripts |
