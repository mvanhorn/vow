# Vow

Vow is a statically typed, compiled language designed for code that agents write, read and change. It aims for Rust-level checking with Go-level compile speed and a language small enough to learn from one document.

```vow
import json

struct Item {
    sku: Str,
    qty: Int,
}

fn parse_items(text: Str) -> Result[[Item], Str] {
    let doc = json.parse(text)?
    let arr = doc.get("items").and_then(fn(v) => v.as_array()).ok_or("missing items")?
    var out: [Item] = []
    for v in arr {
        let sku = v.get("sku").and_then(fn(s) => s.as_str()).ok_or("bad sku")?
        let qty = v.get("qty").and_then(fn(q) => q.as_int()).ok_or("bad qty")?
        out.push(Item { sku: sku, qty: qty })
    }
    Ok(out)
}

fn main() uses io {
    match parse_items(read_all()) {
        Ok(items) => {
            for it in items.sorted_by_key(fn(i) => (-i.qty, i.sku)) {
                print("{it.sku} {it.qty}")
            }
        }
        Err(e) => print("error: {e}"),
    }
}
```

## Why another language

Agents now write much of the code that gets shipped, and they work by a loop: write, compile, read the errors, fix. The language decides how well that loop works.

- Rust catches a lot at compile time, but compiles slowly, and a real share of agent build failures are lifetime and borrow puzzles that are not the bug the agent is chasing.
- Go compiles fast, but nil, ignored errors, non-exhaustive switches and silent integer overflow all get through to runtime, where an agent often can't see them.

Vow keeps the checking and drops the parts that cost agents the most:

- No references, lifetimes or borrow checker. Every value behaves like a copy (mutable value semantics); storage is shared with reference counting and copied on write. `inout` parameters give in-place mutation. Memory is freed deterministically, with no GC.
- No null and no exceptions. `T?` and `Result[T, E]` with `?`. Ignoring a returned `Result` is a compile error.
- Exhaustive `match`, checked with a usefulness algorithm that names the missing case.
- Effects in signatures. `fn save(...) uses fs` says the function touches files; a function with no `uses` is pure, and that is checked through every call. A project's `vow.toml` can cap which effects any of its code may use.
- Contracts. `requires` and `ensures` are checked at runtime by default.
- Integer overflow, out-of-bounds indexing and division by zero stop the program with the source location, never wrap silently.
- Diagnostics as data. Every error has a stable code, `vow check --json` emits one JSON object per line, and fixes are marked applicable or suggestion-only. `vow fix` applies only the ones that can't change meaning, so it can't silence the checks.
- One document. `vow guide` prints the whole language (about 2,500 words). Every example in it is compiled and run in CI.

## Status

The compiler works today; the ecosystem around it is thin. What exists:

| Area | State |
| --- | --- |
| Types | Int, Float, Bool, Str, lists, maps, sets, tuples, structs, enums (recursive enums need no boxing), generics with interface bounds, closures |
| Checking | Inference inside functions, exhaustiveness and unreachable-arm detection, effects, mutability, `inout` exclusivity, ignored-Result detection |
| Errors | 99 diagnostic codes, each documented in `vow explain`; JSON output; machine-applicable fixes |
| Codegen | C11 through the system C compiler; reference counting with copy on write; no leaks across the test suite (checked with `leaks` in CI) |
| Std | prelude (Option, Result, lists, maps, sets, strings, numbers, Heap), io, fs, env, time, rand, math, proc, json |
| Tooling | `run build check test fix fmt explain guide api new` |
| Tests | golden run and error suites, guide examples, CI on Linux and macOS |

Not there yet: concurrency, a package manager, incremental compilation, a debugger, Windows, a language server. `vow fmt` normalizes layout line by line rather than reprinting the syntax tree.

## Agent eval

`eval/` holds the benchmark. Each round gives the same task specs to three agents with the same model and instructions, one each for Vow, Go and Rust. Agents build only through a wrapper that logs every attempt, and their programs are scored on hidden tests generated from reference solutions. The Vow agent learns the language only from `vow guide`, `vow api` and `vow explain`; it has never seen Vow before.

| Round | Model | Tasks | Vow | Go | Rust |
| --- | --- | --- | --- | --- | --- |
| 1: 8 tasks from scratch | Sonnet | 46 hidden tests | 46/46 | 46/46 | 46/46 |
| 2: 3 harder tasks + 2 change requests | Haiku | 30 hidden tests | 30/30, 1 failed build | 30/30 | 30/30 |
| 2: lines of code | | | 671 | 779 | 862 |
| 3: 11 tasks, compile-only (no test runs) | Haiku | 66 hidden tests | 66/66 | 66/66 | 66/66 |
| 3: failed builds | | | 0 | 0 | 0 |
| 3: lines of code | | | 867 | 1,138 | 1,170 |

On these tasks all three languages reach full marks, even when the agent may not run its code, so this eval does not separate them on correctness. It does show that an agent that has never seen Vow, working from `vow guide` alone, writes correct Vow on the first build as reliably as it writes Go and Rust, in about a quarter fewer lines.

The languages differ in what happens when the agent gets something wrong. `eval/hazards/` seeds ten common agent mistakes (an enum case added but not handled, an ignored error, a missing map key used as a value, a parse result used unchecked, silent overflow, a "copy" that aliases, a side effect slipped into a helper, a discarded result of `trim`, map-order dependence, and an off-by-one index as a control) into the same small program in Vow, Go, Rust, Zig and C, builds in release mode, and records how each one surfaces:

| | Vow | Go | Rust | Zig | C |
| --- | --- | --- | --- | --- | --- |
| Rejected at compile time | 6 | 0 | 4 | 5 | 0 |
| Impossible by design | 2 | 0 | 0 | 0 | 0 |
| Fails loudly at runtime | 2 | 1 | 1 | 2 | 0 |
| Runs silently, wrong | 0 | 9 | 5 | 3 | 10 |
| Score (2 / 2 / 1 / 0) | 18/20 | 1/20 | 9/20 | 12/20 | 0/20 |

Zig is built with ReleaseSafe, which keeps its overflow and bounds checks (ReleaseFast removes them). C is built with `cc -O2` and no sanitizers.

That suite was written to probe the hazards Vow targets, so read it as a description of the design rather than a neutral benchmark. The cases and the runner are in the repo.

Each round also fed fixes back into Vow (see the merged PRs): missing prelude helpers (`sort_by_key`, `Heap`, `Map.update`, string predicates), a mis-parsed `-o` flag, `vow api` hiding `json.parse`, and `if` statements whose branches had different types.

## Performance

Measured on an M-series Mac with `python3 bench/compare/run.py`: median of 5 trials, wall time including process start, and every trial's output checked against the expected answer. Toolchains: Go 1.26.5, Rust 1.97.1, Zig 0.16.0, Apple clang 21. Timings move by 20 to 40 percent between runs on a laptop, so treat small gaps as ties.

| Run (release build) | Vow | Go | Rust | Zig | C |
| --- | --- | --- | --- | --- | --- |
| fib(35) | 50 ms | 44 ms | 35 ms | 36 ms | 39 ms |
| sort 2M ints | 49 ms | 263 ms | 57 ms | 184 ms | 187 ms |
| 1M map updates with string keys | 56 ms | 62 ms | 83 ms | 43 ms | 71 ms |
| binary trees, depth 16 x 20 | 65 ms | 59 ms | 60 ms | 55 ms | 54 ms |

Vow's sort uses a radix sort for `[Int]`; C uses `qsort` and Zig `std.mem.sort`. C has no standard hash map, so the C words program carries a small hand-written one.

Each build starts from a copy of the source with a fresh comment, so no program-level cache can answer it. Toolchain standard-library caches stay warm, and Vow gets an empty cache every time:

| Build, median of the 4 programs | Vow | Go | Rust | Zig | C |
| --- | --- | --- | --- | --- | --- |
| release | 135 ms | 187 ms | 194 ms | 4.1 s | 94 ms |
| debug | 134 ms | 221 ms | 173 ms | 1.2 s | 116 ms |

Most of a Vow build is the C compiler, so Vow lands just behind plain C and ahead of Go, Rust and Zig. `vow check` on a generated 11,000-line program takes about 120 ms.

## How it compares

| | Vow | Go | Rust |
| --- | --- | --- | --- |
| Compiles to native code | yes, via C | yes | yes |
| No null | yes | no | yes |
| Exhaustive match | yes | no | yes |
| Effects in signatures | yes, with project policy | no | no |
| Memory model | value semantics + RC | GC | ownership + lifetimes |
| Contracts | runtime-checked | no | no |
| Overflow | panics | wraps | panics in debug, wraps in release |
| JSON diagnostics with fixes | yes, every error | no | yes (`--error-format=json`) |
| Whole language in one tested doc | yes | no | no |

Other agent-first languages cover parts of this ground. Zero (Vercel Labs) stores programs as a semantic graph and returns JSON diagnostics with typed repairs. Mog (Voltropy) is an embedded, statically typed language with a 3,200-token spec and host-granted capabilities. MoonBit constrains model sampling with its type checker. Vera pairs contracts with an SMT solver, and Sigil checks declared effects against inferred ones. HBS (Perry Metzger) compiles but is not yet aimed at users. Vow combines value semantics in place of a borrow checker, effects with a project-wide policy, and contracts on by default, with a compiler fast enough to keep the agent loop short.

## Getting started

```
cargo build --release
./target/release/vow guide | less
./target/release/vow new hello && cd hello && ../target/release/vow run main.vow
```

Needs a Rust toolchain to build the compiler and a C compiler (cc) at run time.

## Layout

- `src/` compiler: lexer, parser, name resolution, type checker, exhaustiveness, C code generator, CLI
- `runtime/vow_rt.c` runtime prepended to every program
- `std/` standard library in Vow
- `docs/guide.md` the language guide (`vow guide`)
- `tests/run`, `tests/errors` golden tests
- `eval/` agent benchmark; `bench/` performance benchmarks
