# Parity checklist

Created 2026-11-27. Each row is a capability a team expects from Rust or Go, or one that Vow adds for agents. A row is done when its Evidence cell links to the conformance test, benchmark or eval result that proves Vow has it. Rows are not removed: removing one needs a recorded reason in the eval ledger.

Spec column: the section of `spec/` that defines the capability.

Parity is the floor. Beating Rust and Go is measured separately, on the vectors frozen in `scorecard/metrics.toml` and reported in `SCORECARD.md`.

## Concurrency

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| Spawn concurrent tasks | `std::thread`, tokio | goroutines | 13.2 | [Spawn and join separate computations](conformance/concurrency/scope_sum.vow), [count shared values from two tasks](conformance/concurrency/shared_parent_local_child.vow) |
| Structured scopes that wait for their tasks | `thread::scope` | `errgroup` | 13.2 | [Discard a handle and wait for its child at scope exit](conformance/concurrency/repeated_join.vow), [nested scope completion](runtime/platform/tests/scheduler.rs) |
| Typed channels, buffered and rendezvous | `mpsc`, crossbeam | `chan` | 13.4 | |
| Select over several channel operations | `crossbeam::select!`, `tokio::select!` | `select` | 13.5 | |
| Cancellation that propagates through scopes | tokio `CancellationToken` | `context` | 13.6 | |
| Data races impossible | `Send`/`Sync` | race detector only | 13.1, 13.8 | |
| No async/await function coloring | (tokio colors) | yes | 13.1 | |
| Panics in a task reported with the task's trace | `JoinHandle` | crash with goroutine trace | 13.7 | |
| Deadlock detection | no | all-goroutines-asleep panic | 13.10 | |
| Multi-core parallelism | yes | yes | 13.9 | |

## Generics and interfaces

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| Generic functions and types | yes | yes | 7.1 | |
| Interface bounds and where clauses | traits | constraints | 7.2 | |
| Default methods | yes | no | 7.5 | |
| Associated types | yes | no | 7.6 | |
| Operator overloading | `std::ops` | no | 7.7 | |
| Dynamic dispatch | `dyn Trait` | interfaces | 7.10 | |
| Zero-cost iterators and adapters | `Iterator` | `iter.Seq` | 7.9, 7.11 | |
| Generic collections without boxing in release builds | yes | yes | 7.11 | |

Chapter 7 runtime fixtures currently run on Cranelift and the interpreter. LLVM still marks this chapter as expected failures. The rows above remain open.

[Generic instantiation](conformance/run/generics.vow) covers functions, structs and methods. [Container and shape clients](conformance/run/default_methods_and_associated_types.vow) exercise a where-constrained associated type, an inherited method and an override. An [unsatisfied bound](conformance/errors/generics/where_bound_unsatisfied.vow) must produce E0307.

[Money addition](conformance/run/builtin_interfaces.vow) and [by-value interface dispatch](conformance/run/any_types.vow) cover narrower cases. Generic indexing, mutable interface receivers and formatting interface values still need runtime coverage.

## Language core

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| Sum types with exhaustive matching | enums | no | 2.13, 5.9 | |
| Errors as values with propagation | `Result`, `?` | `error`, `if err` | 10.1, 10.3 | |
| No null | `Option` | nil | 2.10 | |
| Checked integer overflow | debug only | wraps | 4.4 | |
| Fixed-width integer types | yes | yes | 2.2 | |
| Closures | yes | yes | 6.6 | |
| Memory safety without a garbage collector | ownership | GC | 3.1, 3.9 | |
| Deterministic resource release | `Drop` | `defer` | 3.7, 3.9 | |
| Value semantics with no hidden copies or allocations | moves and borrows | escape analysis | 3.11 | |
| Compile-time constants | `const` | `const` | 6.7 | |
| Pattern matching with guards, ranges and list patterns | yes | no | 5.1 | |

## Modules and packages

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| File-based modules with explicit visibility | `mod`, `pub` | packages, capitalization | 11.1, 11.4 | |
| Package-internal visibility | `pub(crate)` | `internal/` | 11.4 | |
| Manifest and lockfile with content hashes | Cargo.toml, Cargo.lock | go.mod, go.sum | 12.1, 12.5 | |
| Deterministic version resolution | SAT-style | minimal version selection | 12.4 | |
| Namespaced package names | no | module paths | 12.2 | |
| Git, URL and path sources | yes | yes | 12.3 | |
| No code run at install | build.rs runs | yes | 12.6 | |
| Dependencies limited by effects | no | no | 12.7 | |
| Package existence check on add | no | no | 12.9 | |
| Breaking-change detection between versions | cargo-semver-checks | gorelease | 12.10 | |
| Semantic versioning enforced on release | no | no | 12.11 | |

## C interop

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| Call C functions | `extern "C"` | cgo | 18.2 | |
| Generate bindings from a header | bindgen | cgo | 18.9 | |
| C structs, enums, constants | yes | yes | 18.5 | |
| Callbacks from C | yes | yes | 18.7 | |
| Owned C resources released automatically | `Drop` | finalizers | 18.6 | |
| Link system libraries on every OS | yes | yes | 18.8 | |
| C calls visible in signatures | `unsafe` | no | 18.1 | |

## Standard library

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| Lists, maps, sets | yes | yes | 15.2 | |
| Deque, heap, sorted map and set | yes | partial | 15.3 | |
| Unicode strings, graphemes, normalization | crates | partial | 15.4 | |
| Number and text formatting | `format!` | `fmt` | 15.5 | |
| JSON parse, print and typed decode | serde_json | `encoding/json` | 15.6 | |
| Linear-time regex | `regex` | `regexp` | 15.7 | |
| Time, durations and time zones | chrono | `time` | 15.8 | |
| Files and directories | `std::fs` | `os` | 15.9 | |
| Paths | `std::path` | `path/filepath` | 15.10 | |
| Processes | `std::process` | `os/exec` | 15.11 | |
| Environment and arguments | `std::env` | `os` | 15.12 | |
| TCP and UDP | `std::net` | `net` | 15.13 | |
| HTTP client and server | reqwest, hyper | `net/http` | 15.14 | |
| TLS | rustls | `crypto/tls` | 15.15 | |
| Hashing and encodings | crates | `crypto`, `encoding` | 15.16 | |
| Command-line argument parsing | clap | `flag` | 15.17 | |
| Logging | `log`, tracing | `log/slog` | 15.18 | |
| Random numbers | rand | `math/rand` | 15.19 | |
| Big integers and decimals | crates | `math/big` | 15.20 | |

## Toolchain

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| One self-contained download per OS | rustup | yes | 16.12 | |
| Windows, macOS and Linux, native and cross-compiled | yes | yes | 16.12 | [Cross workflow](.github/workflows/cross.yml): all 8 targets built on Linux, macOS and Windows hosts, headers checked, run on each runner that can (Windows on Arm header-checked only) |
| No system C compiler or linker needed | needs linker | yes | 16.12 | [Cross workflow](.github/workflows/cross.yml): bundled rust-lld and shipped sysroots; macOS builds with the developer tools hidden, Windows with no mingw or Visual Studio on PATH |
| Fast development builds (10k lines under 1 s) | no | yes | 16.12 | |
| Incremental rebuild of a one-function edit under 150 ms | no | partial | 16.12 | |
| Release runtime geometric mean below Rust's, no benchmark over 1.10x Rust, faster than Go on every benchmark | yes | no | 3.11, 16.12 | |
| Source stack traces on panic on every OS | yes | yes | 10.5 | |
| Native debugger support | yes | yes | 16.12 | |
| Formatter that keeps comments | rustfmt | gofmt | 17.1, 17.4 | |
| Language server | rust-analyzer | gopls | 16.12 | |
| Stable diagnostic codes with explanations | yes | no | 16.2, 16.9 | |
| JSON diagnostics with a versioned schema | yes | partial | 16.5 | |
| Machine-applicable fixes marked safe or suggestion | partial | no | 16.7, 16.8 | |
| Query CLI and MCP server for agents | no | no | 16.12 | |
| Unit tests next to code | `#[test]` | `_test.go` | 14.1 | |
| Property tests with shrinking | proptest | `testing/quick` | 14.4 | |

## Agent-specific

| Capability | Rust | Go | Spec | Evidence |
| --- | --- | --- | --- | --- |
| Effects declared in every signature | no | no | 8.2, 8.3 | |
| Contracts checked at run time with caller blame | no | no | 9.4 | |
| Fake file system, network, clock, randomness, environment and processes with no mocking code | no | no | 14.5 | |
| Record and replay of effects | no | no | 14.6 | |
| Deterministic simulation of concurrent tests with seed replay | no | no | 14.7 | |
| Vacuous contract detection | no | no | 14.8 | |
| Diagnostics for habits from other languages | partial | no | 1.10 | |
| One guide under 12,000 tokens with every example run in CI | no | no | none yet | |
