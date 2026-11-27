---
title: "Vow: a statically checked, fast-compiling programming language for AI agents"
date: 2026-11-26
type: feat
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
depth: deep
---

# Vow: a statically checked, fast-compiling programming language for AI agents

## Goal Capsule

- Objective: An AI coding agent that has never seen Vow can learn it from one command's output, write a real program, get every mistake back as a structured diagnostic with a suggested fix, and ship a native binary. The compiler is strict enough that most agent bugs never reach runtime, and fast enough that the edit-check loop costs well under a second.
- Means: a Rust-hosted compiler that lowers Vow to C11 and drives the system C compiler (KTD1, KTD2); mutable value semantics with reference counting and copy-on-write in place of a borrow checker (KTD3); effects declared in signatures and checked by the compiler (KTD5); JSON diagnostics with stable codes and machine-applicable fixes (KTD7).
- Authority: Matt's request in this session (match Rust or Go in features or quality, private repo, ship autonomously overnight) > this plan > implementer judgment. Where the plan and reality disagree, reality wins and the plan gets a note.
- Execution profile: one private repo `mvanhorn/vow`, built in milestone PRs (PR1 to PR6), each merged by the agent once `cargo test` and CI pass. Matt is asleep; there is no human checkpoint before morning.
- Stop conditions: each PR has a time box (see Sequencing). When a box expires, merge the subset whose tests pass with main green, record the unfinished scenarios in the README roadmap, and continue to the next PR; never skip a PR wholesale, because later PRs build on it. Never leave main red; never make the repo public.
- Who finishes: the executing agent ships PR1 to PR5, PR6 only with time remaining, and writes the morning report (README status table plus the final chat status). Matt decides whether to go public.

---

## Product Contract

### Summary

Vow is a new compiled language designed around how AI agents actually write code: a small, regular grammar that resembles languages they already know, strict static checks with no escape hatches, effects and contracts visible in every signature, diagnostics built for machines first, and a compiler that answers in milliseconds. It ships with a CLI (`vow`) covering new, build, run, check, test, fmt, explain, fix, api, and guide.

### Problem Frame

Agents now write a large share of new code, and the languages they write it in were designed for humans typing slowly. Rust gives agents the strict checks they need to self-correct but makes them wait on slow compiles and fight the borrow checker, which burns tokens on lifetime puzzles that are rarely the actual bug. Go compiles fast but lets nil pointers, ignored errors, data races, and non-exhaustive switches through to runtime, which is exactly where an agent cannot see them. Dynamic languages fail later still. The tweet that prompted this (Mark Kretschmann, 2026-11-26: "Strictly typed, many compiler checks, but also with a fast compiler, unlike Rust") states the gap plainly, and Chris Lattner's reply that he is giving a talk on the same topic on December 9 shows it is a live question.

An agent-first language also has a problem human languages do not: zero training data. A new language is only usable by agents if it can be learned in-context from a short reference, if its syntax lands on patterns models already know, and if the compiler teaches through its errors.

### Requirements

Language core
- R1. Static, strong typing with no implicit conversions, no null, and no unchecked casts in safe code. Every named function and method signature is fully annotated; local `let` bindings infer; closure parameters may omit types when the expected function type supplies them.
- R2. Algebraic data types: structs, enums with payloads, `Option[T]` (sugar `T?`), `Result[T, E]`, and exhaustive `match` with compile-time exhaustiveness and unreachable-arm checks.
- R3. Generics with monomorphization and interface bounds (`fn max[T: Ord](a: T, b: T) -> T`), plus user interfaces implemented explicitly with `impl Iface for Type`.
- R4. Memory safety without a borrow checker and without a tracing GC: value semantics, automatic reference counting, copy-on-write collections, `inout` parameters for in-place mutation. No dangling references, no data races by construction.
- R5. Errors are values. `?` propagates `Result` and `Option`; ignoring a returned `Result` is a compile error. Panics are reserved for bugs (bounds, overflow, failed contracts, `unwrap` on empty) and report a source location.
- R6. Checked integer overflow, bounds-checked indexing, and division-by-zero traps by default.

Agent-specific checks
- R7. Effects: functions are pure unless they declare `uses` effects (`io`, `fs`, `net`, `env`, `proc`, `time`, `rand`). The compiler rejects calling an effectful function from a function that does not declare the effect. Function-typed parameters can forward their effects so `map`, `filter`, and friends stay usable.
- R8. A package can declare its allowed effects in `vow.toml`; `vow check` fails if any function in the package uses an effect outside that list. This makes "this code cannot touch the network" a statically verified property an agent or reviewer can rely on.
- R9. Contracts: `requires` and `ensures` clauses on functions, checked at runtime with the clause text and call site in the failure message.
- R10. Inline tests: `test "name" { ... }` blocks next to the code, run by `vow test`, with `assert` and `assert_eq` that print both sides on failure.

Tooling for agents
- R11. Every diagnostic has a stable code, a primary span, secondary labels, a help line, and when possible a machine-applicable fix (exact text edit). `--format json` emits one JSON object per diagnostic. The compiler recovers from errors and reports all of them in one pass without cascades.
- R12. `vow explain <code>` prints an explanation with a wrong and a corrected example. `vow fix` applies machine-applicable fixes in place.
- R13. `vow guide` prints the complete language reference in a compact, agent-readable form (target under 4,000 words). `vow api <module>` prints a module's public signatures only, for cheap context loading.
- R14. `vow fmt` is the one canonical formatter, with no configuration.
- R15. `vow new`, `vow build`, `vow run`, `vow check`, `vow test` cover the project lifecycle with zero configuration beyond an optional `vow.toml`.

Performance
- R16. Fast compile: `vow check` on a 10,000-line program completes in under 150 ms on an M-series Mac; `vow run hello.vow` completes end to end in under 500 ms in debug mode.
- R17. Native output: release binaries run within 3x of equivalent Go programs on standard micro-benchmarks (fib, binary-trees, nbody, string building, hash map churn).

Standard library
- R19. Programs span modules via `import`; items are private unless marked `pub`; import cycles are compile errors.
- R20. (Stretch, last in the cut order) Structured concurrency: `scope`, `spawn`, and channels on OS threads with atomic reference counts; values cross threads by copy.
- R18. A standard library covering strings, lists, maps, sets, math, formatting and string interpolation, file system, stdin/stdout, environment and args, time, random, process exit, and JSON encode/decode.

### Success Criteria

- A corpus of at least 40 example and test programs compiles and produces the expected output, including non-trivial programs (a JSON round-trip, a tokenizer, a tiny interpreter, word frequency counting, binary trees).
- An agent eval runs the same task set in Vow, Go, and Rust with the same model, a compiler-in-the-loop budget of 5 iterations, and records first-try compile rate, final pass rate, and iterations to green per language. Vow subagents get only `vow guide`; results and the fact that the build agent authored the tasks are reported honestly in the README.
- The README has an honest feature comparison against Rust and Go, showing where Vow matches, beats, and trails each.

### Scope Boundaries

- Self-hosting the compiler is out of scope.
- A package registry and network dependency fetching are out of scope; local path dependencies only.
- Async/await is outside the language's identity; concurrency, when it lands, is structured (`spawn` inside a scope, channels) not colored functions.

#### Deferred to Follow-Up Work

- A Language Server (LSP). The JSON diagnostics and `vow api` cover most agent needs first.
- A direct native backend (Cranelift) to drop the C compiler from the debug path.
- Networking (`net` effect is reserved in the checker; the HTTP and TCP library is deferred).
- Incremental compilation and per-module caching.

### Sources

- Prompting tweet: Mark Kretschmann (@mark_k), 2026-11-26, screenshot attached to the request.
- Landscape and last-30-days research: summarized in the Appendix.

---

## Planning Contract

### Key Technical Decisions

- KTD1. Compiler implemented in Rust as a single binary crate, `vow`. Rust's enums and exhaustive matching make the compiler's own data structures hard to get wrong, the toolchain is installed, and cargo gives a test harness for free. The irony is fine: the host language is invisible to Vow users.
- KTD2. Backend: lower a typed IR to a single C11 translation unit and invoke the system C compiler (`cc`, clang on macOS) with `-O0` for debug and `-O2` for release. This yields native code, every platform clang targets, and decent optimization in hours instead of weeks. The C compiler is the slowest stage, so debug builds pass minimal flags and `vow check` never invokes it. A Cranelift backend is deferred.
- KTD3. Memory model: mutable value semantics. Every value behaves like a copy; heap-backed values (strings, lists, maps, sets, boxed recursive enums) share storage through a reference count and copy on write when mutated while shared. There are no user-visible references, so reference cycles cannot be formed and RC is complete without a cycle collector. `inout` parameters give in-place mutation without aliasing. Aliasing is excluded by a static exclusivity rule (as in Swift and Hylo): an argument passed `inout` must be a place (variable, field path, or index path) that no other argument of the same call names, contains, or overlaps; violations are E06xx errors. This removes the borrow checker (the main source of Rust's agent friction and a large part of its compile cost) while keeping deterministic memory and no GC pauses. Rejected: Boehm GC (simpler codegen, but nondeterministic and undermines the value-semantics story); Rust-style ownership (the problem being solved).
- KTD4. Ownership convention in generated code: expressions produce owned (+1) values; reading a variable retains; parameters are borrowed (the caller keeps ownership, the callee retains if it stores); owned temporaries are released at the end of the enclosing statement; locals are released at scope exit, including on early `return`, `break`, `continue`, and `?`. Each struct and enum gets generated `retain`, `release`, and `eq` and `hash` functions. Two lowering rules are required from the start because without them common loops go quadratic: compound assignment (`+=` and friends) and mutating method calls on a `var` operate in place on the variable's storage with no retain, and `x = f(x)` where the only use of `x` on the right is that read moves `x` instead of retaining. General last-use move optimization comes later.
- KTD5. Effects are a set on every function type. A call adds the callee's effects to the caller's required set; the checker reports any effect not declared. A function-typed parameter declared `uses *` makes the enclosing function effect-forwarding: each call site's effects are the declared set plus the effects of the argument passed for that parameter. `main` may declare any effects. A `uses *` parameter is second-class: it may be called or passed directly to another `uses *` parameter, but not returned, stored, or captured by an escaping closure (E04xx), so effects cannot be laundered. `extern` functions must declare effects; `extern` outside `std` requires the `ffi` effect in `vow.toml`, and a package with `ffi` is reported as not statically verifiable for effect policy.
- KTD6. Syntax: brace-delimited, newline-terminated statements (Go-style automatic terminator insertion in the lexer), keyword-led declarations (`fn`, `struct`, `enum`, `interface`, `impl`, `let`, `var`, `test`), generics in square brackets, string interpolation with `{expr}`. This lands on what models already write well (Rust, Go, Swift, TypeScript surface syntax) and avoids the two worst agent hazards: significant indentation and ambiguous generic angle brackets. One way to do each thing: no macros, no operator overloading beyond built-in interfaces, no shadowing in the same scope, no implicit returns of unit-typed blocks being confused with values.
- KTD7. Diagnostics are data first. A single `Diagnostic` struct (code, severity, message, primary span, labels, notes, help, fixes) renders to human text with source snippets, or to JSON lines. Codes are stable and grouped by phase (E01xx lex/parse, E02xx names, E03xx types, E04xx effects, E05xx patterns, E06xx ownership/mutability, E07xx contracts and tests, E08xx packages). Fixes are split into `machine_applicable` (a typo'd name, a missing `pub`, `let` to `var`) and `suggestion` (adding `uses`, stub match arms, discarding a `Result`). `vow fix` applies only machine-applicable ones, so it can never silence the bugs the checks exist to catch. Parser recovery is statement-level; the type checker uses an error type that unifies with everything to stop cascades.
- KTD8. Automatic structural equality, hashing, ordering (for types whose fields support it), and debug printing for every struct and enum. Agents should not need derive boilerplate; `==` on two structs just works when the fields support it, and the checker reports when they do not.
- KTD9. Testing via golden files: `tests/run/*.vow` with `// expect:` stdout lines, `tests/errors/*.vow` with `// error: E0xxx` markers on the expected line, driven by a Rust integration test. Every language feature lands with both a passing program and at least one rejected program.
- KTD11. Collections and the prelude are compiler intrinsics: `Str`, `List[T]` (written `[T]`), `Map[K, V]`, `Set[T]`, `Option`, `Result`, `print`, and `eprint` are implemented in the C runtime over per-type type-info records (size, retain, release, eq, hash, show) and land with codegen in PR2. `std/*.vow` holds higher-level modules written in Vow over intrinsics and std-only externs.
- KTD12. Newline handling is wider than Go's: no terminator is inserted inside `(` or `[`, or when the next line starts with `.`, `{`, `=>`, `else`, `requires`, `ensures`, `uses`, `&&`, `||`, or a closing bracket. Models write multi-line signatures and leading-dot chains constantly.
- KTD13. Overflow checks, bounds checks, and contracts stay on in release builds; `--unchecked` is the explicit opt-out. Benchmarks report checked numbers.
- KTD10. Agent learnability is a first-class deliverable: `docs/guide.md` is embedded in the binary (`vow guide`), kept under 4,000 words, and validated by an agent eval (a fresh model writes programs from the guide alone).

### High-Level Technical Design

Directional sketch, not a specification.

```mermaid
flowchart TB
  SRC[.vow files] --> LEX[lexer + terminator insertion]
  LEX --> PARSE[recursive-descent parser with recovery]
  PARSE --> AST[AST]
  AST --> RES[name resolution + module graph]
  RES --> TC[type check + generic instantiation]
  TC --> EFF[effect check]
  EFF --> PAT[exhaustiveness + mutability checks]
  PAT --> IR[typed, monomorphized IR]
  IR --> CG[C11 codegen with RC insertion]
  CG --> CC[system cc]
  CC --> BIN[native binary]
  TC -.-> DIAG[diagnostics: text / JSON / fixes]
  EFF -.-> DIAG
  PAT -.-> DIAG
```

Example program shape:

```text
import std.fs

struct Word { text: Str, count: Int }

fn top_words(text: Str, n: Int) -> [Word]
  requires n > 0
{
  var counts: Map[Str, Int] = Map.new()
  for w in text.split_whitespace() {
    counts[w.lower()] = counts.get(w.lower()).or(0) + 1
  }
  var words = counts.entries().map(fn(e) => Word { text: e.key, count: e.value })
  words.sort_by(fn(a, b) => b.count.cmp(a.count))
  return words.take(n)
}

fn main() uses io, fs {
  match fs.read_file("input.txt") {
    Ok(text) => for w in top_words(text, 10) { print("{w.text}: {w.count}") }
    Err(e) => eprint("cannot read input: {e}")
  }
}

test "counts repeated words" {
  let ws = top_words("a b a", 1)
  assert_eq(ws[0].text, "a")
}
```

### Assumptions

- The repo name `vow` and the language name Vow are agent choices; an unrelated small GitHub project used the name `keel-lang`, so Keel was rejected.
- "Match Rust or Go in features or quality" is read as: the core feature set an agent uses daily (types, ADTs, generics, interfaces, errors, collections, closures, modules, tests, formatter, fast native builds), not the full ecosystem. The README will state the remaining gap plainly instead of claiming parity.
- CI runs on `ubuntu-latest` only, to stay within the private repo's free Actions minutes (macOS minutes bill at 10x).
- Merging own PRs to `mvanhorn/vow` after CI passes is covered by Matt's standing authorization for his own repos.

### Sequencing

PR1 front end (1h) -> PR2 types, generics, codegen, runtime, intrinsics (2.5h) -> PR3 effects, modules core, contracts, tests, diagnostics tooling (1.5h) -> PR4 stdlib, fmt (1.5h) -> PR5 guide, agent eval, benchmarks, optimization, README (1h) -> PR6 stretch: concurrency (remaining time). Each PR merges before the next starts. The README status table is updated in every PR so a morning report always exists. A quick learnability check (draft guide, 5 small tasks, fresh subagents) runs at the end of PR2 and its observed mistakes feed PR3 diagnostics.

Cut order when a box overruns: U15, then U14's Rust comparison, then U12 polish, then U13 eval breadth, then U10 breadth beyond strings, lists, maps, and JSON. U3 to U9 and `vow guide` are the protected core.

---

## Implementation Units

| U-ID | Title | Key files | Depends on |
|---|---|---|---|
| U1 | Repo scaffold, CLI skeleton, CI | `Cargo.toml`, `src/main.rs`, `.github/workflows/ci.yml` | none |
| U2 | Lexer, parser, AST, diagnostics core | `src/lexer.rs`, `src/parser.rs`, `src/ast.rs`, `src/diag.rs` | U1 |
| U3 | Name resolution and type checker | `src/resolve.rs`, `src/types.rs`, `src/check.rs` | U2 |
| U4 | Generics, interfaces, monomorphization | `src/check.rs`, `src/mono.rs` | U3 |
| U5 | C codegen, RC/COW runtime | `src/codegen.rs`, `runtime/vow_rt.h`, `runtime/vow_rt.c` | U4 |
| U6 | Effects and package effect policy | `src/effects.rs`, `src/package.rs` | U3, U11 |
| U7 | Exhaustiveness, mutability, unused-Result checks | `src/patterns.rs`, `src/check.rs` | U3 |
| U8 | Contracts, inline tests, `vow test` | `src/check.rs`, `src/codegen.rs`, `src/driver.rs` | U5 |
| U9 | JSON diagnostics, `explain`, `fix` | `src/diag.rs`, `src/explain.rs` | U2 |
| U10 | Standard library | `std/*.vow`, `runtime/*.c` | U5, U11 |
| U11 | Modules and `vow.toml` (lands in PR3, before U6) | `src/package.rs`, `src/resolve.rs` | U3 |
| U12 | Formatter | `src/fmt.rs` | U2 |
| U13 | Guide, `api`, agent eval | `docs/guide.md`, `src/api.rs`, `eval/` | U10 |
| U14 | Benchmarks and README comparison | `bench/`, `README.md` | U10 |
| U15 | Structured concurrency (stretch) | `src/check.rs`, `runtime/` | U10 |

### PR1: Front end and diagnostics

Waits on: nothing.

### U1. Repo scaffold, CLI skeleton, CI

- Goal: private repo `mvanhorn/vow`, cargo binary with subcommand dispatch, GitHub Actions running `cargo test` on ubuntu.
- Requirements: R15.
- Files: `Cargo.toml`, `src/main.rs`, `src/driver.rs`, `.github/workflows/ci.yml`, `.gitignore`, `LICENSE` (MIT, private until Matt decides).
- Approach: no external crates beyond what is clearly worth it (none needed for the compiler core; keep build fast and dependency-free).
- Test scenarios: `vow --help` lists subcommands; unknown subcommand exits 2 with a usage message.
- Verification: `cargo test` green locally and in CI.

### U2. Lexer, parser, AST, diagnostics core

- Goal: parse the full surface grammar with recovery, and render diagnostics with source snippets.
- Requirements: R11, KTD6, KTD7.
- Files: `src/lexer.rs`, `src/parser.rs`, `src/ast.rs`, `src/diag.rs`, `src/source.rs`, `tests/golden.rs`, `tests/errors/parse_*.vow`.
- Approach: hand-written lexer with terminator insertion after identifiers, literals, `)`, `]`, `}`, and keywords `return`, `break`, `continue`; Pratt parser for expressions; statement-level recovery that skips to the next terminator or closing brace.
- Test scenarios: every syntax form round-trips through parse without errors; a missing closing brace reports one E01xx error with the opening brace as a secondary label; three independent syntax errors in one file produce three diagnostics; string interpolation with nested braces parses.
- Verification: golden error tests pass.

### PR2: Types, generics, codegen, runtime

Waits on: PR1 merged.

### U3. Name resolution and type checker

- Goal: resolve names across a module, check every expression, infer `let` types, report all type errors with fixes where obvious.
- Requirements: R1, R2, R5, R6.
- Files: `src/resolve.rs`, `src/types.rs`, `src/check.rs`, `tests/errors/type_*.vow`, `tests/run/*.vow`.
- Approach: bidirectional checking with a simple unifier for generic inference at call sites; an `Error` type that absorbs further errors; `?` desugars to an early return with the error converted only when types match exactly (no implicit `From`).
- Test scenarios: mismatched argument type reports E03xx with expected and found; using an undefined name suggests the closest in-scope name as a fix; `?` on a `Result` in a function returning `Option` is rejected; calling a function and dropping its `Result` is rejected with a suggestion to handle it (`?` is offered when the return type matches); integer literal overflow is rejected.
- Verification: golden tests.

### U4. Generics, interfaces, monomorphization

- Goal: generic functions, structs, and enums; interfaces with explicit impls; built-in interfaces `Eq`, `Ord`, `Hash`, `Show` satisfied structurally.
- Requirements: R3, KTD8.
- Files: `src/check.rs`, `src/mono.rs`, `tests/run/generics_*.vow`, `tests/errors/generics_*.vow`.
- Test scenarios: `max[T: Ord]` works for Int, Str, and a user struct; calling it with a type lacking `Ord` reports which field blocks it; a generic `Stack[T]` with methods works for two element types; missing interface method in an impl is reported with a fix stub.
- Verification: golden tests.

### U5. C codegen, RC/COW runtime

- Goal: generate C for the monomorphized program and run it.
- Requirements: R4, R6, R16, R17, KTD2, KTD3, KTD4.
- Files: `src/codegen.rs`, `runtime/vow_rt.h`, `runtime/vow_rt.c` (embedded in the binary via `include_str!`), `tests/run/*.vow`.
- Approach: one C file per build in a cache dir keyed by content hash; RC header on every heap object; checked arithmetic via compiler builtins; panics print `file:line:col` and message to stderr and exit 101.
- Test scenarios: copying a list then mutating the copy leaves the original unchanged; a recursive enum (linked list, expression tree) builds and drops without leaks (verified with a debug allocation counter that must return to zero at exit); overflow panics with location; out-of-bounds index panics with index and length; closures capture by value; building a 1,000,000-character string with `+=` finishes in well under a second.
- Verification: golden run tests; leak counter test.

### PR3: Agent checks and diagnostics tooling

Waits on: PR2 merged.

### U6. Effects and package effect policy

- Requirements: R7, R8, KTD5.
- Files: `src/effects.rs`, `src/package.rs`, `tests/errors/effect_*.vow`, `tests/run/effect_*.vow`.
- Test scenarios: pure function calling `print` is rejected with a suggestion adding `uses io`; `list.map(f)` with an effectful closure requires the caller to declare that effect; `vow.toml` with `effects = ["io"]` rejects a function using `fs`; `main` can use everything; a `compose` that returns a closure capturing a `uses *` parameter is rejected; `extern` in a user package without `ffi` is rejected.

### U7. Exhaustiveness, mutability, unused-Result checks

- Requirements: R2, R5.
- Files: `src/patterns.rs`, `tests/errors/match_*.vow`, `tests/errors/mut_*.vow`.
- Test scenarios: missing enum variant reported with a suggestion adding the arm; unreachable arm warned; assigning to a `let` binding rejected with a fix changing it to `var`; passing a `let` binding to an `inout` parameter rejected; `f(inout xs, xs)` and `swap(inout xs[0], inout xs[1])` rejected by the exclusivity rule.

### U8. Contracts, inline tests, `vow test`

- Requirements: R9, R10.
- Files: `src/check.rs`, `src/codegen.rs`, `src/driver.rs`, `tests/run/contracts_*.vow`, `tests/test_cmd.rs`.
- Test scenarios: failing `requires` panics with clause text and caller location; `ensures` can refer to `result`; `vow test` runs all test blocks, reports pass and fail counts, exits non-zero on failure, and prints both sides of a failing `assert_eq`.

### U9. JSON diagnostics, `explain`, `fix`

- Requirements: R11, R12.
- Files: `src/diag.rs`, `src/explain.rs`, `docs/errors/*.md` (embedded), `tests/diag_json.rs`.
- Test scenarios: `--format json` output parses as JSON lines with code, spans (line, column, byte offsets), and fixes; `vow fix` on a file with a typo'd name makes it compile, and leaves suggestion-only diagnostics untouched; every code emitted by the compiler has an `explain` entry (enforced by a test that scans the source for codes).

### PR4: Standard library, modules, formatter

Waits on: PR3 merged.

### U10. Standard library

- Requirements: R18.
- Files: `std/*.vow`, `runtime/*.c`, `tests/run/std_*.vow`.
- Test scenarios: string split, trim, find, replace, parse_int returning `Result`; list sort, map, filter, reverse, contains; map insert, get, remove, iteration order defined (insertion order); JSON parse then stringify round-trips; fs read and write a temp file; env args.

### U11. Modules and `vow.toml`

- Requirements: R8, R15.
- Files: `src/package.rs`, `src/resolve.rs`, `tests/projects/*`.
- Test scenarios: a project with `src/main.vow` importing `src/util/strings.vow` builds; non-`pub` items are not visible across modules (with a fix suggesting `pub`); import cycles are reported.

### U12. Formatter

- Requirements: R14.
- Files: `src/fmt.rs`, `tests/fmt/*`.
- Test scenarios: formatting is idempotent on every file in `tests/run`; comments are preserved; `vow fmt --check` exits 1 on unformatted input.

### PR5: Learnability, evaluation, benchmarks

Waits on: PR4 merged.

### U13. Guide, `api`, agent eval

- Requirements: R13, KTD10.
- Files: `docs/guide.md`, `src/api.rs`, `eval/tasks/*.md`, `eval/README.md`, `eval/results.md`.
- Test scenarios: `vow guide` prints the embedded guide; `vow api std.str` prints only public signatures; guide code blocks are extracted and compiled by a test so the guide can never drift from the compiler.
- Verification: same task set in Vow, Go, and Rust, fresh subagent per task, same model, up to 5 compiler-in-the-loop iterations (`vow check --format json`, `vow run`; `go build`; `cargo build`). `eval/results.md` records first-try compile rate, final pass rate, iterations to green, and runtime failures per language, plus the model used. At least one task needs shared mutable structure (a graph mutated by id) so the cost of having no references is measured.

### U14. Benchmarks and README comparison

- Requirements: R16, R17.
- Files: `bench/*.vow`, `bench/go/*.go`, `bench/rust/*.rs`, `bench/run.sh`, `README.md`.
- Test scenarios: benchmark programs produce identical output across Vow, Go, and Rust; compile-time benchmark on a generated 10,000-line program.
- Approach: after the first table, profile and optimize (retain/release elision for borrowed parameters, last-use moves, checker hot paths), then rerun and record before and after numbers.

### PR6: Structured concurrency (stretch)

Waits on: PR5 merged.

### U15. Structured concurrency

- Requirements: R20.
- Approach: `scope { let t = spawn work(x); ... t.join() }` on OS threads with atomic RC; values cross threads by copy, so no data races.
- Test scenarios: parallel sum matches sequential sum; a task cannot outlive its scope (compile error).

---

## Verification Contract

| Gate | Command | Applies to |
|---|---|---|
| Unit and golden tests | `cargo test` | every PR |
| Lints | `cargo clippy -- -D warnings` (warnings fixed, not suppressed) | every PR |
| Corpus | golden harness over `tests/run/*.vow` plus `examples/*.vow`; corpus count at least 40 by PR5 | PR2 onward |
| Compile speed | `bench/compile_speed.sh` reports `vow check` time on a generated 10k-line file | PR5 |
| Runtime speed | `bench/run.sh` table vs Go and Rust | PR5 |
| Agent eval | `eval/README.md` procedure, results in `eval/results.md` | PR5 |

## Definition of Done

- PR1 to PR5 merged with CI green on main; PR6 merged only if it is green, otherwise listed in the README roadmap. Every unit's test scenarios exist as passing tests, or are listed as cut in the roadmap.
- `vow guide` content compiles (guide test) and the README states measured numbers, not targets.
- No dead experimental code, no `#[allow]` added to silence real warnings, no TODO left without a matching item in the README's roadmap.
- The repo is private.

---

## Appendix

### Landscape research (2026-11-26)

- About 52 agent-oriented languages are catalogued at agentlanguages.dev. The closest are Zero (Vercel Labs; semantic-graph source, JSON diagnostics with typed repairs, `World` capability), Mog (Voltropy; embedded, statically typed, 3,200-token spec, host-granted capabilities), MoonBit (type-constrained sampling), Vera (contracts plus Z3), Sigil (declared effects must match inferred effects).
- Requested features, ranked: fast check loop; strict static types; machine-readable diagnostics with fixes; explicit effects and capabilities; errors as values; one way to do things; determinism; grep-friendly code; diff-friendly syntax with no significant whitespace; batteries-included stdlib; familiar syntax with a small spec; contracts; generics over macros.
- Evidence: about 94% of LLM compile errors in TypeScript are type errors (Mundler et al., PLDI 2025); 16.7% of Rust compile errors are ownership or lifetime errors (arXiv 2608.00661); compiler-driven repair loops fix most errors (RustAssistant). Several benchmarks show little correctness difference across languages and that remaining failures are domain invariants, which argues for contracts and fast feedback over heavier type machinery.
- Main objection in the community: zero training data. Vow's answers: familiar syntax, an embedded guide under 4,000 words, diagnostics that teach, and an eval that measures it.
- Ideas no one has combined, used here: mutable value semantics as the alternative to lifetimes; effects with package-level policy; contracts on by default; compile speed as a published, tested number.
