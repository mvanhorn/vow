---
title: Vow 1.0, the agent-first language - Plan
type: feat
date: 2026-11-27
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
deepened: 2026-11-27
---

# Vow 1.0, the agent-first language - Plan

## Goal Capsule

- Objective: Coding agents ship correct software in Vow measurably more often, with fewer wasted turns and fewer silent bugs, than in Rust, Go, Zig, TypeScript or Python, shown by a preregistered multi-model eval whose tasks are authored blind to Vow. Teams can pick Vow over Rust or Go for real projects on Windows, macOS and Linux without missing a capability they need, and Vow measures better than both Rust and Go on every vector of the scorecard (R32), with agents doing the testing.
- Means: a spec-first rebuild of the compiler as one query-based engine with Vow's own IR, Perceus-style reference counting, Cranelift for development builds and LLVM for release builds (KTD3, KTD4, KTD5), steered from the first week by a standing agent eval (KTD13).
- Authority: the user's instructions, then this plan's Requirements, then its Key Technical Decisions, then unit Approach text. The prototype (tag `v0-prototype`) is reference material only and never overrides this plan.
- Execution profile: two private repos (`mvanhorn/vow` and a new `mvanhorn/agent-lang-eval`). Work ships as the PR groups in Implementation Units, run unattended by `ce-work` in order, each group merged by the agent once CI passes on all three operating systems and, from PR5 on, the eval smoke suite shows no drop against the last merged score.
- Stop conditions: the run ends only when every row of the parity checklist (R31) has linked evidence, Vow wins every scorecard vector (R32), and every Success Criterion holds with linked evidence, or when the user stops it. A step that needs something only the user can give (money, a public release, a credential) is skipped, reported in the status, and returned to; it never ends the run. Time of day, length of the run, and "good enough" are not stop conditions.
- Who finishes: the agent builds, verifies, merges and reports. The user decides only the items under Open Questions marked as user gates.

---

## Product Contract

### Summary

Rebuild Vow from a clean start as a production language for agents. The first deliverable is an eval that runs agents on real multi-file tasks across six languages and several models, because nothing else tells us whether a language decision helps agents. The compiler is rebuilt around a written specification, a single incremental engine that serves builds, checks, the language server and agent queries, and two native backends with no dependency on a system C compiler. On top of Rust and Go parity, Vow adds what only an effects-aware language can offer agents: tests that run code under fake files, network and clock with no mocking code, contracts that are checked for being vacuous, dependencies limited by the effects they may use, and a machine-readable fix plan wherever one is possible.

### Problem Frame

The overnight prototype proved the core ideas compile and run: value semantics without a borrow checker, effects in signatures, exhaustive matching, errors as data. It built faster than Go and Rust, and its hazard suite scored 18/20 against Rust's 9/20. It also stopped short of everything a team needs: no concurrency, packages, C interop, language server, Windows support or real formatter, and a C backend that ties it to a system compiler. Its agent eval saturated: all three languages hit 100% on small single-file tasks, so the claim that Vow is better for agents is unproven.

The field is crowded with unproven claims. Vera, Zero, Mog and MoonBit all market themselves to agents, and none has published a head-to-head agent-success benchmark (landscape research). Critics of Zero call structured diagnostics "decades old" and ask for measured results. Research on agent evals shows that harness choice moves scores more than language choice does, and that small tasks saturate, so a credible eval needs identical harnesses, multi-file tasks, hidden tests, several models and k trials.

### Key Decisions

- Start fresh, keep the learnings. The prototype is tagged and used as reference; nothing is migrated forward by default. (session-settled: user-directed, chosen over evolving the prototype: "build this the right way from the start and iterate.") Governs R9, R16.
- Windows, macOS and Linux are all first-class from the first commit. (session-settled: user-directed, chosen over Mac and Linux first: a language for agents has to run wherever developers work.) Governs R16, R29.
- The agent eval is a core deliverable, built first, in its own repo. (session-settled: user-directed, chosen over keeping a small eval inside the compiler repo.) Governs R1 to R8.
- No corner cutting for speed of delivery. Prefer the design that is right at 1.0 over the one that is fastest to build. (session-settled: user-directed.) Governs R16 to R20.

### Requirements

Agent eval

- R1. A separate private repo runs the same tasks in Vow, Rust, Go, Zig, TypeScript and Python through one identical harness: same agent CLI, tools, prompt template, time and token budgets.
- R2. Tasks come from eight families that separate languages: multi-file change requests on existing 1-3k line projects, bug localization and fix, cross-cutting refactors, concurrency and resource correctness, spec implementation checked by fuzz or differential tests, library and API use, long-horizon build-from-spec, and ports between languages.
- R3. Hidden tests live outside the agent's workspace, run only in the harness, and test behavior through a language-neutral interface (CLI, stdin/stdout, files, HTTP).
- R4. Every task runs on at least four models (Haiku, Sonnet and Opus through Claude Code, plus Codex), at least 5 trials per model-language-task cell, on the user's subscriptions only.
- R5. Each run records pass@1 with confidence intervals, pass^k, failed builds, turns and tool calls to first green, tokens, wall time, silent-wrong results (visible tests pass, hidden fail), regressions on existing tests, and final code size.
- R6. Credibility controls: tasks and reference solutions are written by an agent that is never shown Vow, before any Vow port exists. The task list and headline metric are frozen in a dated commit before the first scored run. A private held-out split is never used for tuning, and a "Vow docs in context" ablation is reported.
- R7. Results are recorded through the user's eval tool ledger, with pre and post audits and charts, and nothing is published.
- R8. The eval runs on demand for one language or family, so every Vow PR from PR5 onward can show its effect on the score.

Language

- R9. A normative language specification and a conformance suite define Vow; the compiler is correct when it passes the suite, on both backends.
- R10. Concurrency: structured tasks and channels in which data races cannot happen, with cancellation and no colored functions.
- R11. Generics and interfaces strong enough for real libraries: generic types and functions, interface bounds, default methods, associated types, and generic collections and iterators with no boxing cost in release builds.
- R12. Modules and packages: file-based modules with explicit `pub`, a package manifest and lockfile with content hashes, deterministic resolution, namespaced names, and no code run at install.
- R13. Dependencies are limited by effects: a project can state the most effects each dependency may use, and the compiler rejects a dependency that exceeds it, including through C interop.
- R14. C interop: import a C header to generate reviewable Vow bindings, and call C with an explicit `ffi` effect.
- R15. A standard library that covers what agents reach for: collections, strings and Unicode, formatting, JSON, regex, time and time zones, files and paths, processes, environment, TCP and UDP, HTTP client and server, TLS, hashing, command-line arguments, logging and random numbers.

Toolchain

- R16. One self-contained download per OS. Vow builds, runs, tests and cross-compiles for Windows, macOS and Linux with no other compiler, linker or SDK installed.
- R17. Development builds are fast: a fresh `vow run` of a 10k-line project finishes in under 1 second, and a one-function edit rebuilds in under 150 ms.
- R18. Release builds are optimized: on the benchmark suite, Vow's runtime geometric mean is below Rust's, no single benchmark is slower than 1.10x Rust, and Vow is faster than Go on every benchmark.
- R19. Crashes and contract failures print a Vow-source stack trace on every OS and backend. Release binaries carry debug info that native debuggers understand on all three operating systems; development binaries do on Linux and macOS.
- R20. One incremental engine serves `vow build`, `vow check`, the language server and `vow query`, so an edit re-checks only what it affects.
- R21. `vow fmt` reprints from the syntax tree, keeps comments, and is idempotent.
- R22. Every diagnostic has a stable code, a versioned JSON form, an `explain` entry, and where possible a fix plan marked safe or suggestion-only; `vow fix` applies only safe fixes.

Agent-only capabilities

- R23. Tests can run any code under fake files, network, clock, randomness, environment and processes with no mocking code, and record or replay the effect log.
- R24. A deterministic simulation mode runs concurrent tests under a seeded scheduler and fake effects, and replays a failing seed exactly.
- R25. Contracts are checked for being vacuous: the test runner flags a contract that never fails under mutation or generated inputs.
- R26. `vow api --diff` reports breaking changes between versions, including a function gaining an effect, and publishing enforces semantic versioning from it.
- R27. `vow query` and an MCP server answer the questions agents ask: definition, references, callers, the effects and contracts of a function, and the type at a position.
- R28. The whole language is taught by one guide under 12,000 tokens, shipped with an AGENTS.md section and a skill file, and every example in it is compiled and run in CI.

Quality

- R29. CI runs the conformance suite, unit tests, leak and sanitizer checks and the backend differential tests on Windows, macOS and Linux for every PR.
- R30. A program fuzzer generates well-typed Vow programs and fails CI when the two backends disagree.
- R31. A parity checklist in the repo lists every Rust and Go capability in scope, with a link to the test or eval result that proves Vow has it.
- R32. A scorecard (`SCORECARD.md`, generated from measurements) compares Vow with Rust and Go on every vector, each with a metric frozen before Vow is measured on it: agent success and silent-wrong rate (the eval), agent turns and tokens to green, compile-time bug catching (the hazard suite), diagnostic quality measured as the rate at which an agent fixes an error from the diagnostic alone, fresh build time, one-function rebuild time, runtime speed, peak memory, binary size, startup time, concurrency safety (races and deadlocks caught by tests), cross-compile setup steps, install steps, and the steps an agent needs to fake an effect in a test. Vow must beat both Rust and Go on every vector; a tie or loss is a failing row. Each vector's workload must be able to separate the three languages: the cross-compile and install vectors use a realistic program that uses TLS and links a C library (where Go needs cgo and a C cross toolchain, and Rust needs a per-target C toolchain), install steps are counted from the release archive on a clean machine with access to the private repo excluded, and the runtime vector is judged on the geometric mean.

### Success Criteria

- On the frozen eval's held-out split, run once after the improvement loop ends, Vow has the highest pass^5 of the six languages on the change-request, bug-fix and refactor families for each of the four models separately, by at least 10 percentage points over the next language, with the lower bound of the 95% confidence interval on that lead above zero.
- On the same held-out run, Vow has the fewest silent-wrong results and the fewest regressions of all six languages.
- Vow needs the fewest turns to first green on median, and its failed-build count is no worse than Rust's.
- Every row of the parity checklist (R31) links to evidence.
- Vow beats both Rust and Go on every scorecard vector (R32), on all three operating systems where the vector is OS-dependent.
- R17 and R18 hold on the benchmark suite on all three operating systems.

The headline metric, frozen with the task list under R6, is pass^5 on the three families above, judged on the held-out split. Public-split scores drive the improvement loop in U30 and are reported as tuning-set results. If Vow does not win, the loop continues and the held-out split is re-run only on a new final version, until it wins or the user stops the run.

### Scope Boundaries

Not in this plan:

- A self-hosting compiler. Writing the compiler in Vow is a maturity signal, not a user benefit, and would delay everything else.
- A debugger front end. R19 makes existing debuggers work; building one is not needed.
- Garbage collection, references or a borrow checker. Value semantics with reference counting is the memory model.
- Making any repo, artifact, benchmark or result public. That is the user's call.
- User-defined effect handlers beyond the built-in effects. Considered and not built: the built-in fakes cover the testing need (R23) and handler design would add a large surface. Revisit if eval tasks show agents need custom effects.
- A self-updating toolchain (`vow self update`). Considered and not built: R16 needs only a clean download and install, and an updater can be added later without touching stored data or shared interfaces.
- A hosted public package registry. Packages resolve from git and content hashes (KTD10); a hosted index can be added later without changing the lockfile format.

#### Deferred to Follow-Up Work

- A WebAssembly target.
- Editor extensions beyond the language server (VS Code, Zed packaging).
- Porting the eval to independent outside task authors once the user decides to share it.

---

## Planning Contract

### Key Technical Decisions

- KTD1. Fresh workspace in the same repo. Tag the current main as `v0-prototype`, remove prototype code from main in the first Vow PR, and build a new Cargo workspace. Prototype tests, hazards, benchmarks and guide text are reviewed and copied in only where they match the spec. (session-settled: user-directed, chosen over evolving the prototype: user asked to start fresh and build it right.) Governs R9.
- KTD2. Spec first. `spec/` holds the normative specification, written before the matching compiler work, and `conformance/` holds tests keyed to spec sections. The guide (R28) is a separate teaching document derived from the spec.
- KTD3. Query engine on Salsa, pinned to one version and vendored behind a thin internal API, with per-item queries and durability levels for the standard library. Astral's `ty` runs both a batch CLI and a language server on one Salsa engine, which shows one engine for both is practical. Salsa is pre-1.0 and breaks between releases, hence the pin.
- KTD4. Vow IR with explicit ownership. Lowering produces an IR with explicit `dup`, `drop`, `reset` and `reuse`, borrow inference, drop specialization and frame-limited reuse, following Koka's Perceus and Lean 4. Reference counts are non-atomic until a value is sent to another task; sending marks the value's graph shared and atomic, as Lean does. Values cannot form cycles because the language has no references.
- KTD5. Two native backends from the same IR: Cranelift (`cranelift-codegen` and `cranelift-object`) for `vow run`, `vow test` and debug builds, and LLVM through `inkwell` with a pinned LLVM version for `--release`. No C backend. Panics abort with a trace; neither backend relies on stack unwinding, which Cranelift does not support on Windows or macOS. Vow's own crash traces come from line tables the compiler embeds and the runtime reads, so they work on every OS and backend. Cranelift emits only DWARF, which Windows debuggers do not read, so `vow build --debugger` on Windows builds through LLVM at `-O0` with CodeView. (session-settled: user-approved, chosen over keeping C and over a hand-written native backend: Rust and Zig both moved to a fast debug backend plus LLVM for release.) Governs R16, R17, R18.
- KTD6. Self-contained linking. Ship LLD from the pinned LLVM and a sysroot per target: Linux links statically against musl by default, macOS links against shipped `libSystem` text stubs, Windows links against shipped mingw-w64 import libraries and the UCRT. A project that binds a system C library on Linux (R14) links dynamically against glibc through shipped glibc stub libraries instead, chosen automatically when the manifest declares a system library; static musl cannot load distro shared libraries. Research found no end-to-end proof for macOS and Windows, so U15 starts with a spike that links a hello-world for all three from one host before anything depends on it.
- KTD7. The runtime's platform layer is a Rust `staticlib` built with `panic=abort` for every target and shipped precompiled. Targets match KTD6's link modes: x86_64 and aarch64 `*-apple-darwin`, `*-unknown-linux-musl`, `*-unknown-linux-gnu` (for the glibc mode) and `*-pc-windows-gnullvm` (an MSVC-target staticlib would need MSVC CRT objects that mingw-w64 does not provide). Rust's standard library already handles files, sockets, threads, time and processes correctly on all three operating systems, and `rustls` gives TLS without OpenSSL. Collections, strings and everything above the platform layer are written in Vow.
- KTD8. Concurrency is structured. `task.scope` opens a scope, `spawn` starts a task inside it, the scope waits for or cancels its children, and channels carry values by copy or move. Tasks are stackful coroutines in the Rust platform layer, multiplexed on a work-stealing pool of OS threads. Channel operations, scope joins and sleeps park the coroutine; network I/O goes through a per-runtime poller, so it parks and can be cancelled; blocking file, process and `ffi` calls hand off the OS thread and the pool starts a replacement, as Go does for syscalls. Code is written as ordinary blocking calls, so there is no async/await and no function coloring. The seeded simulation scheduler (U20) uses the same park points as its yield points. Spawning is an effect, `uses task`. Swift's flow-sensitive `sending` has had soundness holes, so values cross tasks only by copy or move.
- KTD9. Effects dispatch through a handler table. Each built-in effect (fs, net, clock, rand, env, proc, io, task, ffi) is a set of operations called through a per-task handler table. Tests install fake handlers with no code changes, and record or replay the effect log (R23). Release builds that use only default handlers compile the calls to direct calls, so production code pays nothing.
- KTD10. Packages follow Go, not npm. Minimal version selection, so the oldest version that satisfies every requirement wins and resolution is deterministic. A lockfile with algorithm-tagged content hashes, namespaced `owner/name` package names, sources from git or URLs, and no build scripts. The manifest declares each dependency's allowed effects (R13). `vow add` checks that a package exists and answers with a machine-readable error when it does not, which guards against package names agents invent.
- KTD11. C interop uses `libclang` from the bundled LLVM to read headers and write `.vow` binding files that are committed and reviewed, as Rust's `bindgen` does, rather than importing headers at compile time. Bound functions carry `uses ffi`. Values crossing into C are copied or passed as opaque handles, never as reference-counted pointers.
- KTD12. A lossless syntax tree (rowan-style green and red trees) is shared by the parser, formatter, language server and fix engine, so fixes and formatting never lose comments.
- KTD13. The eval harness runs each attempt in a fresh Docker container per language with the toolchain preinstalled. It drives agents through `claude -p` and `codex exec` on subscription logins only: Claude Code gets a long-lived subscription token from `claude setup-token`, passed into each container as `CLAUDE_CODE_OAUTH_TOKEN` with `ANTHROPIC_API_KEY` unset (macOS keeps the interactive login in the Keychain, which a Linux container cannot read), and Codex mounts `~/.codex/auth.json` read-only. It captures their transcripts for turn and token counts, then runs hidden tests in a separate container. It writes results to the user's eval tool ledger.
- KTD14. Syntax stays close to the prototype's Rust, Swift and TypeScript-like surface, because models write familiar syntax better and Vow has no training data. New syntax is added only where a feature needs it.
- KTD15. Diagnostics are data first. Each diagnostic is a structured value with code, spans, message, notes and fix edits; terminal text, JSON, the language server and the MCP server all render that one value.

### High-Level Technical Design

Compiler pipeline. One query database feeds every front end and both backends.

```mermaid
flowchart TB
  SRC[Source files] --> CST[Lossless syntax tree]
  CST --> DB[(Query database)]
  DB --> RES[Names and modules]
  RES --> TY[Types, effects, exhaustiveness, contracts]
  TY --> DIAG[Diagnostics and fix plans]
  TY --> VIR[Vow IR]
  VIR --> RC[RC insertion, borrow inference, reuse]
  RC --> CL[Cranelift dev backend]
  RC --> LL[LLVM release backend]
  CL --> LINK[Bundled LLD and sysroots]
  LL --> LINK
  RT[Runtime: Vow std + Rust platform staticlib] --> LINK
  LINK --> BIN[Native binary for Windows, macOS or Linux]
  DIAG --> CLI[vow CLI]
  DIAG --> LSP[Language server]
  DIAG --> MCP[vow query and MCP server]
  CST --> FMT[Formatter]
```

Value lifecycle under concurrency (KTD4, KTD8).

```mermaid
stateDiagram-v2
  [*] --> Unique: created
  Unique --> SharedLocal: dup within one task
  SharedLocal --> Unique: drop leaves one owner
  SharedLocal --> Copied: mutate while shared (copy on write)
  Copied --> Unique
  Unique --> SharedAtomic: sent over a channel without copy
  SharedLocal --> SharedAtomic: sent over a channel without copy
  SharedAtomic --> [*]: last drop
  Unique --> [*]: drop
```

Eval run (KTD13).

```mermaid
flowchart TB
  T[Frozen task: instruction, workspace, hidden tests, references] --> C[Fresh container per language]
  C --> A[Agent CLI: Claude Code or Codex, same prompt and budget]
  A --> W[Agent workspace with build wrapper logging every attempt]
  W --> H[Hidden tests in a separate container]
  H --> M[Metrics: pass, silent-wrong, regressions, turns, tokens, time, size]
  M --> L[Eval ledger, audits, charts]
```

Delivery sequence. The eval comes first and gates every compiler group from PR5 on.

```mermaid
flowchart TB
  P1[PR1 eval harness and baseline] --> P5
  P2[PR2 spec, conformance, fresh workspace] --> P3[PR3 front end and diagnostics]
  P3 --> P4[PR4 IR, RC, runtime, Cranelift, linking]
  P4 --> P5[PR5 LLVM release backend and differential testing]
  P4 --> P6[PR6 concurrency and effect fakes]
  P4 --> P7[PR7 packages and C interop]
  P4 --> P8[PR8 standard library]
  P4 --> P9[PR9 formatter, language server, incremental cache, test runner]
  P5 --> P10[PR10 guide and distribution]
  P6 --> P10
  P7 --> P10
  P8 --> P10
  P6 --> P9
  P9 --> P10
  P10 --> P11[PR11 full eval and improvement loop]
```

### Output Structure

```text
vow/
  spec/                  normative language specification, one file per chapter
  conformance/           tests keyed to spec sections (run, error, fmt, concurrency, ffi), plus expected-fail.toml
  compiler/
    vow_syntax/          lexer, lossless syntax tree, parser
    vow_db/              query database (vendored Salsa wrapper)
    vow_hir/             names, modules, packages
    vow_types/           type, effect, exhaustiveness and contract checking
    vow_diag/            diagnostics, fix plans, explain catalog
    vow_ir/              Vow IR, lowering, RC and reuse passes
    vow_cranelift/       dev backend
    vow_llvm/            release backend
    vow_link/            LLD driver, sysroots, targets
    vow_pkg/             manifest, resolver, lockfile, effect policy
    vow_ffi/             header import
    vow_fmt/             formatter
    vow_lsp/             language server
    vow_query/           query CLI and MCP server
    vow_test/            test runner, fakes, simulation, contract mutation
    vow_cli/             the vow binary
  runtime/
    platform/            Rust staticlib (panic=abort) per target
  std/                   standard library in Vow
  docs/guide.md          the one-document guide
  bench/                 runtime and build benchmarks
  fuzz/                  program generator and backend differential fuzzing
  PARITY.md              the parity checklist
  SCORECARD.md           generated Vow vs Rust vs Go scorecard (R32)
  scorecard/             metric definitions and the generator

agent-lang-eval/
  harness/               runner, agent adapters, containers, metrics
  tasks/<family>/<task>/ instruction, workspace per language, hidden tests, references
  heldout/               private split, encrypted or gitignored outside the eval machine
  results/               ledger exports and charts
  PREREGISTRATION.md     frozen task list and headline metric
```

### Assumptions

- The user's Claude Max and Codex subscriptions allow the eval's volume when the runs are spread over several nights. If rate limits bite, runs are scheduled in batches, never moved to paid APIs.
- Docker Desktop on this Mac runs the Linux eval containers. The eval measures agents, not the host OS, so Linux containers are fair to all six languages.
- Windows CI uses GitHub's hosted `windows-latest` runners on the private repo.
- Copying the LLVM, LLD and mingw-w64 import libraries into the download is permitted by their licenses (Apache 2.0 with LLVM exception, and mingw-w64's permissive licenses). U29 records each license.

### Sequencing and Risks

| Risk | Effect | Mitigation |
| --- | --- | --- |
| Self-contained linking on macOS and Windows fails in a way no project has documented | R16 slips | U15 opens with a three-OS hello-world link spike before any other backend work depends on it; fallback is to detect and use an installed system linker on that OS only, recorded in PARITY.md as a gap |
| Salsa breaking changes | Engine churn | Vendored pin behind an internal API (KTD3) |
| Cranelift code is too slow for agents' test runs | Slow feedback | Dev builds are for iteration; `vow test --release` exists, and the perf gate in U18 measures test-suite time on both |
| Perceus with mutation and copy-on-write is less studied than its functional form | Hidden copies, leaks | Leak checks in CI, a copy-count benchmark, and differential tests against the reference interpreter in U17 |
| Vow loses the eval at first because models have never seen it | Success criteria not met | Expected; the frozen headline metric plus the docs ablation separate language design from familiarity, and U30 feeds results back into the language and guide |
| Eval subscription rate limits | Slow eval cycles | Smoke suite for per-PR checks (R8), full runs batched overnight |
| LLVM bundle size | Large download | Accepted for 1.0; split into components later only if the download becomes a measured problem |
| Cranelift cannot emit Windows debug info | Native debugging of dev builds on Windows | Vow's own traces cover crashes on every OS; `--debugger` routes Windows debug builds through LLVM with CodeView (KTD5) |
| Static musl cannot load distro C libraries | C interop with system libraries on Linux | Automatic dynamic glibc linking when a system library is declared (KTD6), tested in U22 |

---

## Implementation Units

| U-ID | Title | Main files | Depends on |
| --- | --- | --- | --- |
| U1 | Eval harness | `harness/` | none |
| U2 | Task suite and preregistration | `tasks/`, `PREREGISTRATION.md` | U1 |
| U3 | Baseline run | `results/` | U2 |
| U4 | Fresh workspace and three-OS CI | `Cargo.toml`, `.github/workflows/` | none |
| U5 | Language specification | `spec/` | U4 |
| U6 | Conformance suite and runner | `conformance/`, `compiler/vow_test/` | U5 |
| U7 | Lexer and lossless syntax tree | `compiler/vow_syntax/` | U6 |
| U8 | Query database, names, modules | `compiler/vow_db/`, `compiler/vow_hir/` | U7 |
| U9 | Type, effect and contract checking | `compiler/vow_types/` | U8 |
| U10 | Diagnostics and fix plans | `compiler/vow_diag/` | U9 |
| U11 | Vow IR and lowering | `compiler/vow_ir/` | U9 |
| U12 | RC insertion and reuse | `compiler/vow_ir/` | U11 |
| U13 | Runtime platform layer | `runtime/platform/` | U4 |
| U14 | Cranelift backend | `compiler/vow_cranelift/` | U12, U13 |
| U15 | Linking, sysroots, cross-compiling | `compiler/vow_link/` | U14 |
| U16 | LLVM release backend | `compiler/vow_llvm/` | U15 |
| U17 | Differential testing and fuzzing | `fuzz/` | U16 |
| U18 | Benchmarks and performance gates | `bench/` | U16 |
| U19 | Tasks, scopes and channels | `compiler/`, `std/task/`, `runtime/platform/` | U15 |
| U20 | Effect fakes and deterministic simulation | `compiler/vow_test/`, `std/` | U19 |
| U21 | Packages, lockfile and effect policy | `compiler/vow_pkg/` | U15 |
| U22 | C header import | `compiler/vow_ffi/` | U21 |
| U23 | Standard library | `std/` | U15 |
| U24 | Formatter | `compiler/vow_fmt/` | U7 |
| U25 | Language server, query CLI, MCP server | `compiler/vow_lsp/`, `compiler/vow_query/` | U10 |
| U26 | Persistent incremental cache | `compiler/vow_db/` | U15 |
| U27 | Test runner: properties and contract mutation | `compiler/vow_test/` | U20 |
| U28 | Guide, AGENTS.md and skill | `docs/guide.md` | U23, U27 |
| U29 | Distribution | `.github/workflows/release.yml`, `dist/` | U16, U22 |
| U31 | Flagship programs written by agents | `examples/flagship/`, eval repo `flagship/` | U28, U29 |
| U30 | Full eval, parity checklist, improvement loop | `PARITY.md`, eval `results/` | all |

### PR1: Agent eval harness and baseline (repo `mvanhorn/agent-lang-eval`)

Waits on: nothing.

### U1. Eval harness

- Goal: one command runs a task for a language, model and trial count and records every metric in R5.
- Requirements: R1, R3, R4, R5, R7, R8
- Dependencies: none
- Files: `harness/run.py`, `harness/agents/claude.py`, `harness/agents/codex.py`, `harness/containers/<lang>/Dockerfile`, `harness/metrics.py`, `harness/ledger.py`, `harness/tests/test_metrics.py`, `harness/tests/test_run_smoke.py`
- Approach:
  1. One Dockerfile per language pins its toolchain version; the Vow image installs a given Vow build.
  2. Agent adapters launch the CLI headless in the container with the same prompt template, tools, time budget and turn budget, and parse the transcript for turns, tool calls and tokens (KTD13). In the headline condition every language gets the same tool set (shell plus that language's standard CLI and language server) and an AGENTS.md slot of the same token budget holding its own toolchain guidance. Vow-only tools such as the `vow query` MCP server run only in a separately reported ablation.
  3. A build wrapper inside the workspace logs every build attempt and result, as the prototype's `eval/bin/compile` did.
  4. Hidden tests are copied into a separate container after the agent finishes, so the agent can never read them.
  5. Results go to the eval tool ledger through its `run-cmd` interface, with the frontmost-app check disabled for container runs.
  6. Each batch interleaves languages in random order, so every model-task pair runs all six languages in the same window, and every attempt logs the served model ID. A silent model or CLI update then hits every language alike.
- Patterns to follow: prototype `eval/bin/compile` and `eval/score.py` (tag `v0-prototype`), the user's eval tool `spec.json` four-component format.
- Test scenarios:
  - A trivial task whose reference solution is copied in as the "agent" passes its hidden tests and records pass, zero failed builds and the code size.
  - A do-nothing agent fails every hidden test, and the pre-audit's do-nothing check rejects it.
  - An agent workspace that tries to read the hidden-test path finds nothing.
  - A transcript fixture with known turns and tokens produces those exact counts.
  - A build that fails twice and then passes records two failed builds and the turn of first green.
  - A program that passes visible tests and fails hidden tests is recorded as silent-wrong.
  - A transcript that reports API-key authentication fails the run.
  - The scheduler's batch plan puts all six languages of a model-task pair in the same batch.
- Verification: a smoke task runs end to end for all six languages with one model and one trial, and the ledger's post-audit passes.

### U2. Task suite and preregistration

- Goal: a frozen suite in the eight R2 families, written without knowledge of Vow, plus a held-out split.
- Requirements: R2, R3, R6
- Dependencies: U1
- Files: `tasks/<family>/<task>/task.md`, `tasks/<family>/<task>/workspace/<lang>/`, `tasks/<family>/<task>/hidden/`, `tasks/<family>/<task>/reference/<lang>/`, `PREREGISTRATION.md`, `harness/tests/test_tasks_valid.py`
- Approach:
  1. A task-author subagent receives the R2 family list and the instruction to write tasks for Rust, Go, Zig, TypeScript and Python only, and is never shown Vow. Public specs and Exercism-style problems are the seeds; change-request and bug-fix tasks get an existing 1-3k line project per language.
  2. At least 4 public tasks per family and 2 held-out per family. The held-out count for the change-request, bug-fix and refactor families is raised to what a power calculation gives for detecting a 10-point pass^5 gap at k=5 per model; the calculation and resulting counts go into `PREREGISTRATION.md`.
  3. Each task's reference solution passes its hidden tests in all five languages, so a failure is the agent's, not the task's.
  4. `PREREGISTRATION.md` records the task list hash, the headline metric from Success Criteria, the headline condition from U1 (tools and context per language), the smoke subset, the exclusion rules and the model IDs, in a dated commit before any scored run. The hash covers `task.md`, `hidden/`, and the Rust, Go, Zig, TypeScript and Python workspace and reference directories; Vow paths are excluded from it and validated separately, because the Vow ports are added after the freeze.
  5. Vow workspaces and reference solutions are written after the freeze, by porting, by a subagent that has not seen any eval results, and reviewed for equal difficulty.
  6. The smoke subset is a fixed list of frozen public tasks, at least one per R2 family, used for per-PR checks (R8). It is ported to Vow in stages as the features each task needs land (see U18).
  7. The same Vow-blind author writes the R32 measurement sets for Rust and Go (and the other three languages where they apply): a diagnostic-repair set of at least 40 programs per language, each with one compile error, run by a one-turn harness mode in which the agent sees only the compiler output; a concurrency hazard set of seeded race and deadlock programs with tests; and an effect-fake reference function per language. It also writes the specs and hidden acceptance suites for the five U31 flagship programs. All of these enter the preregistration hash before PR3 merges; if PR1 has already merged, they ship as a follow-up eval-repo PR that must merge before PR3.
- Test scenarios:
  - The validator rejects a task whose hidden tests pass on the untouched workspace.
  - The validator rejects a task whose reference fails its hidden tests in any language.
  - The validator rejects a task missing a workspace for any of the six languages once Vow ports exist.
  - Changing a frozen task after the preregistration commit fails the validator's hash check.
  - Adding a Vow port to a frozen task does not change the preregistration hash.
  - An untouched Vow workspace that fails a different set of hidden tests than the untouched workspaces in the other five languages is rejected as not equivalent.
- Verification: the validator passes for every task, and the preregistration commit predates every result file.

### U3. Baseline run

- Goal: measure where the five established languages and the `v0-prototype` Vow stand before the rebuild.
- Requirements: R4, R5, R7
- Dependencies: U2
- Files: `results/baseline/`, `results/baseline/README.md`
- Approach: run the public split on all four models at k=5. The prototype gets only the tasks its feature set can express, and the gap is recorded as a gap. Record attempts and tokens per subscription quota window, and use them to schedule the smoke cadence and the U30 full runs.
- Test expectation: none, because this unit produces measurements. Its correctness rests on U1 and U2.
- Verification: the ledger holds every cell, the post-audit passes, and charts render.

### PR2: Specification, conformance suite and fresh workspace (repo `mvanhorn/vow`)

Waits on: nothing. This group is a separate PR because it lives in a different repo from PR1.

### U4. Fresh workspace and three-OS CI

- Goal: an empty Cargo workspace with CI green on Windows, macOS and Linux.
- Requirements: R29
- Dependencies: none
- Files: `Cargo.toml`, `compiler/vow_cli/`, `.github/workflows/ci.yml`, `README.md`
- Approach: tag `v0-prototype`, remove the prototype sources from main, keep `docs/plans/`, and create the workspace from Output Structure (KTD1). CI runs build, tests, `clippy -D warnings` and the conformance runner on all three operating systems. The conformance job gates against `conformance/expected-fail.toml` (U6), so CI is green while chapters that are not built yet fail as listed.
- Test expectation: none, because this unit is scaffolding. CI passing on three operating systems is its check.
- Verification: `vow --version` builds and runs on all three CI runners.

### U5. Language specification

- Goal: a normative specification covering every feature in this plan, before the compiler implements it.
- Requirements: R9, R10, R11, R12, R13, R14, R23, R24
- Dependencies: U4
- Files: `PARITY.md`, `scorecard/metrics.toml`, `SCORECARD.md` (placeholder), `spec/01-lexical.md` through `spec/18-ffi.md` (lexical structure, types, values and ownership, expressions, patterns, functions, generics and interfaces, effects, contracts, errors and panics, modules, packages, concurrency, testing and fakes, standard library contract, diagnostics, formatting, C interop)
- Approach: start from the prototype guide and plan for the core (KTD14), then specify the new features: interfaces with associated types and default methods, iterators as an interface with no allocation, structured concurrency (KTD8), effect handler tables and fakes (KTD9), packages and effect policy (KTD10), and FFI (KTD11). Each rule gets a stable section number that conformance tests cite.
- Test expectation: none, because the specification is prose. U6 turns it into tests.
- Also: commit a dated `PARITY.md` skeleton listing every Rust and Go capability in scope, derived from R10 to R27 and the standard-library areas in R15, with empty evidence links. Later units fill in links; removing a row after this commit needs a recorded reason in the eval ledger. In the same commit, freeze `scorecard/metrics.toml` with each R32 vector's metric, workload and win rule, before Vow is measured on any of them.
- Verification: every chapter has at least one conformance test planned against it in U6, a review pass finds no feature in Requirements without a chapter, and `PARITY.md` has a row for every capability in scope.

### U6. Conformance suite and runner

- Goal: a suite that defines correctness for any Vow compiler, and a runner that checks it.
- Requirements: R9, R29
- Dependencies: U5
- Files: `conformance/run/`, `conformance/errors/`, `conformance/fmt/`, `conformance/README.md`, `compiler/vow_test/src/conformance.rs`, `compiler/vow_test/tests/runner.rs`
- Approach: test format follows the prototype's golden tests (`// error: CODE`, `// exit:`, `// stderr:`) plus a `// spec: <section>` tag on every test. Port prototype tests that match the spec, then add tests for every chapter. The runner reports results per spec section and per backend. A checked-in `conformance/expected-fail.toml` lists each test or spec section not implemented yet, per backend. The runner passes when exactly those tests fail, and fails on any unexpected failure or unexpected pass, so each unit removes its chapters from the list as it lands.
- Patterns to follow: prototype `tests/golden.rs`, `tests/run/`, `tests/errors/` (tag `v0-prototype`).
- Test scenarios:
  - A test with a wrong expected output fails with a diff naming the spec section.
  - A test missing a `// spec:` tag fails the runner's lint.
  - A `// error: E0xxx` test passes only when that code is reported on that line.
  - Bless mode rewrites expected outputs and changes nothing else.
  - A test listed in `expected-fail.toml` that passes fails the run until its entry is removed.
  - A test not listed that fails fails the run.
- Verification: the runner executes the whole suite; with every test listed as expected-fail before the compiler exists, the CI conformance job is green on all three operating systems.

### PR3: Front end and diagnostics

Waits on: PR2, merge order only. The group starts as soon as the PR2 branch has committed the lexical, syntax, types, effects and modules chapters with their conformance tests, and is built on top of that branch; it merges after PR2. This group is a separate PR because the user asked for a loop of PRs with checks between them, and the parser and checker form the first compiler stage worth reviewing on its own.

### U7. Lexer and lossless syntax tree

- Goal: parse any Vow file into a syntax tree that keeps every byte, with error recovery.
- Requirements: R9, R21, R22
- Dependencies: U6
- Files: `compiler/vow_syntax/src/lexer.rs`, `compiler/vow_syntax/src/parser.rs`, `compiler/vow_syntax/src/tree.rs`, `compiler/vow_syntax/tests/`
- Approach: rowan-style green and red trees (KTD12). The parser never stops at the first error; it records it and resynchronizes at statement and item boundaries. String interpolation is lexed into tree nodes, not re-parsed later.
- Test scenarios:
  - Printing the tree of every conformance file reproduces the file byte for byte.
  - A file with three unrelated syntax errors reports all three with correct spans.
  - An unterminated string reports one error and the rest of the file still parses.
  - Interpolation with nested braces and escaped braces parses into the right nodes.
  - A 50k-line generated file parses in under 100 ms.
- Verification: all lexical and syntax chapters of the conformance suite pass at the parse stage.

### U8. Query database, names and modules

- Goal: the incremental engine and name resolution across files and modules.
- Requirements: R12, R20
- Dependencies: U7
- Files: `compiler/vow_db/src/lib.rs`, `compiler/vow_hir/src/`, `compiler/vow_hir/tests/`
- Approach: vendored, pinned Salsa behind `vow_db` (KTD3). Inputs are file texts and the package graph; queries are per item. Modules are files, `pub` controls visibility, and import cycles between modules are an error.
- Test scenarios:
  - Editing one function's body re-runs the body query for that function only, checked with query execution counters.
  - Editing a function's signature re-checks its callers and nothing else.
  - An import cycle between two modules reports both import sites.
  - A private item used from another module reports a visibility error with a fix to add `pub`.
  - Standard library queries are not revalidated after a user-file edit (durability).
- Verification: the module chapter of the conformance suite passes at the check stage.

### U9. Type, effect and contract checking

- Goal: the full static semantics from the specification.
- Requirements: R9, R10, R11, R13, R22
- Dependencies: U8
- Files: `compiler/vow_types/src/infer.rs`, `compiler/vow_types/src/interfaces.rs`, `compiler/vow_types/src/effects.rs`, `compiler/vow_types/src/exhaustive.rs`, `compiler/vow_types/src/mutability.rs`, `compiler/vow_types/tests/`
- Approach: local inference inside functions with explicit signatures at items. Interface resolution with associated types and default methods. Effect inference inside bodies is checked against declared `uses`. Exhaustiveness uses the usefulness algorithm. `inout` exclusivity and the ignored-Result and unused-pure-result rules carry over from the prototype.
- Patterns to follow: prototype `src/check.rs`, `src/check_body.rs`, `src/patterns.rs` (tag `v0-prototype`) for rules and messages, not structure.
- Test scenarios:
  - A generic function with an interface bound accepts a conforming type and rejects a non-conforming one, naming the missing method.
  - Calling a `uses fs` function from a function without `uses fs` reports the call site and offers adding the effect as a suggestion-only fix.
  - A match missing one enum case names the missing case.
  - Passing the same variable as two `inout` arguments is rejected.
  - Ignoring a returned `Result` is rejected; ignoring a returned `Unit` is allowed.
  - An associated type used through a bound resolves to the concrete type at the call site.
- Verification: every check-stage conformance test passes.

### U10. Diagnostics and fix plans

- Goal: every diagnostic is structured data with a code, JSON form, explanation and fix plan.
- Requirements: R22, R27
- Dependencies: U9
- Files: `compiler/vow_diag/src/`, `compiler/vow_diag/catalog/`, `compiler/vow_cli/src/check.rs`, `compiler/vow_diag/tests/`
- Approach: one diagnostic value rendered four ways (KTD15). JSON output carries a schema version, is paginated with an explicit truncation marker, and uses distinct exit codes for user errors and compiler faults. `vow fix --plan` prints the edits without applying them; `vow fix` applies only safe ones. The agent-habit hints from the prototype (`as`, `unwrap_or`, iterator chains, format specs) carry over.
- Test scenarios:
  - Every code emitted anywhere in the compiler has a catalog entry; a test scans the source to enforce it.
  - `vow check --json` output validates against the published schema for every error-stage conformance test.
  - `vow fix` on a file applies the safe fix and leaves a suggestion-only fix untouched.
  - Applying a safe fix and re-checking never produces a new error, across all error-stage conformance tests.
  - An internal compiler fault exits with its own code and a JSON record marked as a compiler bug.
- Verification: the diagnostics chapter of the conformance suite passes, and `vow explain` prints an entry for every code.

### PR4: IR, reference counting, runtime, Cranelift and linking

Waits on: PR3 for U11, U12, U14 and U15 (lowering consumes the checked program). U13, the runtime platform layer, depends only on U4 and starts as soon as U4 is on the PR2 branch, in its own session, so it is ready when the rest of the group needs it. This group is a separate PR because it is the first point where Vow programs run.

### U11. Vow IR and lowering

- Goal: lower checked programs to an IR that both backends consume.
- Requirements: R9, R18
- Dependencies: U9
- Files: `compiler/vow_ir/src/ir.rs`, `compiler/vow_ir/src/lower.rs`, `compiler/vow_ir/src/interp.rs`, `compiler/vow_ir/tests/`
- Approach: a typed, block-structured IR with monomorphized generics, explicit overflow-checked arithmetic, bounds checks and contract checks. A small reference interpreter over the IR serves as the oracle for U17. This unit also writes `std/core`, the prelude the run-stage tests need: `String`, `List`, `Map`, `Option` and `Result`, plus print and format, in Vow over the platform layer. U23 extends this prelude rather than creating it.
- Test scenarios:
  - Every run-stage conformance test produces its expected output in the reference interpreter.
  - Integer overflow, division by zero and out-of-bounds indexing stop with the source location.
  - A generic function used at two types lowers to two specialized functions.
- Verification: every run-stage conformance test that needs only the core prelude passes in the interpreter; the rest stay listed in `expected-fail.toml` until their units land.

### U12. Reference counting and reuse

- Goal: insert ownership operations so value semantics runs at native speed.
- Requirements: R18
- Dependencies: U11
- Files: `compiler/vow_ir/src/rc.rs`, `compiler/vow_ir/src/borrow.rs`, `compiler/vow_ir/src/reuse.rs`, `compiler/vow_ir/tests/rc.rs`
- Approach: Perceus-style insertion of `dup` and `drop`, borrow inference for parameters, drop specialization, and frame-limited reuse, with copy on write for mutation of shared values (KTD4).
- Test scenarios:
  - Building a list by repeated push in a loop performs no copies, checked with the runtime's copy counter.
  - Mutating a copy of a list leaves the original unchanged and copies exactly once.
  - A tree rebuilt by a recursive function reuses the old nodes in place when they are uniquely owned.
  - Every conformance program ends with zero live allocations in the leak checker.
- Verification: the copy-count and leak tests pass, and the interpreter shows identical output before and after the passes.

### U13. Runtime platform layer

- Goal: a precompiled platform library for every target.
- Requirements: R15, R16
- Dependencies: U4
- Files: `runtime/platform/Cargo.toml`, `runtime/platform/src/`, `runtime/platform/tests/`
- Approach: a Rust `staticlib` with `panic=abort` exposing a small C ABI for allocation, reference counts, files, sockets, threads, time, processes, environment and TLS (KTD7). Built in CI for the KTD7 targets (x86_64 and aarch64 macOS, Linux musl, Linux glibc and Windows gnullvm) and shipped as artifacts.
- Test scenarios:
  - Each exported function behaves the same on all three CI runners, run through a Rust test harness that calls the C ABI.
  - Reading a missing file returns an error value, never a panic.
  - Atomic and non-atomic reference count operations agree under a multi-thread stress test.
- Verification: the library builds for all eight KTD7 targets and its tests pass on the three native runners.

### U14. Cranelift backend

- Goal: native code for development builds.
- Requirements: R17, R19
- Dependencies: U12, U13
- Files: `compiler/vow_cranelift/src/`, `compiler/vow_cranelift/tests/`
- Approach: translate the IR to Cranelift functions, emit objects with `cranelift-object`, and emit DWARF line tables for native debuggers. A panic walks frames by frame pointer and maps addresses through the line tables the compiler embeds for the runtime (KTD5), so the trace works the same on every OS.
- Test scenarios:
  - Every run-stage conformance test not listed in `expected-fail.toml` passes when compiled with Cranelift.
  - A panic three calls deep prints all three Vow function names and source lines.
  - A fresh build of a generated 10k-line program finishes under 1 second on all three CI runners.
- Verification: the conformance suite passes on the Cranelift backend on all three operating systems against `expected-fail.toml`, with every chapter delivered by PR3 and PR4 removed from it.

### U15. Linking, sysroots and cross-compiling

- Goal: `vow build`, `vow run` and `vow test` work with nothing else installed, for any target from any host.
- Requirements: R16
- Dependencies: U14
- Files: `compiler/vow_link/src/`, `compiler/vow_link/sysroots/`, `compiler/vow_link/tests/`, `compiler/vow_cli/src/build.rs`
- Execution note: start with a spike that links a hello-world for Linux, macOS and Windows from one macOS host, using LLD and the shipped sysroots, before building anything else in this unit.
- Approach: drive LLD in-process. Linux targets link musl statically, macOS targets link against `libSystem` text stubs, and Windows targets link against mingw-w64 import libraries, mingw-w64 CRT objects, LLVM libunwind and the UCRT (KTD6). Each sysroot also carries clang's builtin resource headers from the pinned LLVM and that target's libc headers (musl, glibc, mingw-w64, macOS), which U22's header import needs. `--target` accepts the six supported triples.
- Test scenarios:
  - A hello-world built on each CI runner for all three operating systems runs correctly on its own runner, with binaries moved between runners as CI artifacts.
  - The macOS CI runner builds with Xcode command line tools hidden from `PATH` and still succeeds.
  - The Windows runner builds with no Visual Studio in `PATH` and still succeeds.
  - An unknown `--target` lists the supported triples.
  - A hello-world linked in glibc mode against the `*-unknown-linux-gnu` platform library runs on the Linux runner.
- Verification: the cross-compile matrix passes in CI and the conformance suite runs on all three operating systems through the full toolchain.

### PR5: LLVM release backend, differential testing and performance

Waits on: PR4 (needed before this group can start: the release backend links through U15). This group is a separate PR because the user asked for a loop of PRs with eval checks between them, and this is the first group whose effect on runtime speed the eval and benchmarks can measure.

### U16. LLVM release backend

- Goal: optimized release binaries with full debug info.
- Requirements: R18, R19
- Dependencies: U15
- Files: `compiler/vow_llvm/src/`, `compiler/vow_llvm/tests/`
- Approach: translate the IR to LLVM IR through `inkwell` pinned to one LLVM version, run the standard optimization pipeline, and emit DWARF on Linux and macOS and CodeView on Windows. Overflow checks use LLVM's overflow intrinsics. Because R18 requires beating Rust and Go, the Vow IR feeds LLVM facts Rust cannot always prove: value semantics with no aliasing (payload loads and stores of value parameters carry scoped alias metadata; the reference-count header is never covered by a no-alias claim, because a dup can make two parameters share one cell), range analysis that removes overflow checks the compiler proves cannot fire and widens or defers the check on reductions so loops still vectorize, reference-count elision for values that never escape, bounds-check hoisting out of loops whose range is known, and unboxed monomorphized collections. Each optimization lands with a benchmark that shows its gain.
- Test scenarios:
  - Every run-stage conformance test passes under `--release`.
  - A release binary's crash trace names Vow source lines on all three operating systems.
  - On Windows, a `--debugger` build opens in WinDbg with Vow source lines and a breakpoint on a Vow function hits.
  - A release build of the fib benchmark is at least 2x faster than the Cranelift build.
  - A loop over a list by index compiles with no bounds check inside the loop body, checked in the emitted IR.
  - A function that builds and drops a local list performs no atomic or non-atomic reference-count operations, checked in the emitted IR.
  - `f(x, x)` with one owned and one borrowed parameter, where the owned one is mutated, copies exactly once and ends with zero live allocations under `--release`.
  - A sum over a `List[Int]` by index compiles to a vectorized loop with no per-iteration overflow branch, checked in the emitted IR.
- Verification: the conformance suite passes on the LLVM backend on all three operating systems.

### U17. Differential testing and fuzzing

- Goal: prove the two backends and the reference interpreter agree.
- Requirements: R29, R30
- Dependencies: U16
- Files: `fuzz/gen/`, `fuzz/diff.rs`, `.github/workflows/fuzz.yml`
- Approach: a generator of well-typed, terminating Vow programs (Csmith-style) that runs each program in the interpreter, the Cranelift build and the LLVM build, and compares output and exit code. CI runs a fixed seed range per PR and a long run nightly.
- Test scenarios:
  - A deliberately injected miscompile in one backend is caught within the per-PR seed budget.
  - Every generated program type-checks; a generator bug that emits an ill-typed program fails the fuzz job with the seed.
  - A failing seed reproduces with one command.
- Verification: the per-PR fuzz job is green on all three operating systems.

### U18. Benchmarks and performance gates

- Goal: hold R17 and R18 with numbers in CI.
- Requirements: R17, R18
- Dependencies: U16; the concurrent-pipeline benchmark also needs U19, the JSON and HTTP benchmarks U23, and the edit-latency check U26
- Files: `bench/programs/`, `bench/run.py`, `bench/baseline.json`, `.github/workflows/bench.yml`, `scorecard/generate.py`, `scorecard/tests/`, `eval/hazards/` (ported to Rust and Go)
- Approach: port the prototype's four benchmarks and add string building, JSON parsing, HTTP request handling, a concurrent pipeline and a 10k-line build. Rust, Go and Zig versions sit alongside; results compare against `bench/baseline.json`. Gates turn on as their dependencies land: in PR5 the compute benchmarks (the four ported ones and string building), a staged runtime check on them (no regression against `bench/baseline.json` and no benchmark above 1.25x Rust, from PR5 to PR9) and the fresh 10k-line build check; the concurrent pipeline in PR6; JSON and HTTP in PR8; the 150 ms one-function-edit check in PR9. By PR10 the full R17 and R18 rule gates every PR. Peak memory, binary size and startup time gate the same way: from PR5 they fail when Vow exceeds the Rust or Go figure by more than a staged margin recorded in `scorecard/metrics.toml`, and the margin reaches zero by PR10.
- Scorecard generator: `scorecard/generate.py` reads benchmark, hazard-suite, step-count and eval results and writes `SCORECARD.md`, marking each R32 vector won, tied or lost under the frozen win rules. The prototype hazard suite is ported to Rust and Go for the compile-time bug-catching vector, and a scripted step counter covers the cross-compile, install and fake-effect vectors.
- Eval smoke baseline: in the eval repo, port the smoke tasks (U2) that need only the core prelude to Vow, run them once and record the result as the baseline the smoke gate compares against. PR6 to PR8 port further smoke tasks as their features land.
- Scored checkpoint: once PR5 merges, run the ported headline-family smoke tasks on all four models at k=5, compare against the U3 baseline for the other five languages, and log the gap in the ledger. Design-level findings become spec changes before PR6 to PR8 build on them.
- Patterns to follow: prototype `bench/compare/run.py` (tag `v0-prototype`).
- Test scenarios:
  - The runner fails when a Vow benchmark's output differs from the expected answer.
  - From PR10, the gate fails when Vow's release geometric mean is not below Rust's, any single benchmark exceeds 1.10x Rust, or any benchmark is not faster than Go.
  - From PR5 to PR9, the gate fails on a regression against `bench/baseline.json` or a benchmark above 1.25x Rust.
  - The scorecard generator marks a tied vector as failing and a missing measurement as unproven.
  - Peak memory, binary size and startup time are recorded for Vow, Rust and Go on every benchmark and feed the scorecard (R32).
  - The gate fails when a fresh build of the 10k-line project exceeds 1 second, and, from PR9, when a one-function edit exceeds 150 ms.
- Verification: the benchmark job passes on all three operating systems for every gate enabled at this PR.

### PR6: Concurrency and effect fakes

Waits on: PR4 (needed before this group can start: tasks need the runtime and backends). Merge order only with PR5. This group is a separate PR because the user asked for a loop of PRs with eval checks between them, and concurrency changes the runtime and the type checker together.

### U19. Tasks, scopes and channels

- Goal: structured concurrency in which data races cannot happen.
- Requirements: R10
- Dependencies: U15
- Files: `std/task/`, `compiler/vow_types/src/effects.rs`, `compiler/vow_ir/src/rc.rs`, `runtime/platform/src/sched.rs`, `conformance/concurrency/`
- Approach: `task.scope`, `spawn`, typed channels and `select` per KTD8. Values cross tasks by copy or move, and moved values are marked shared and switch to atomic reference counts (KTD4). Cancellation propagates through scopes, and a scope never outlives its parent.
- Test scenarios:
  - Ten thousand tasks incrementing a counter through a channel produce the exact total every run.
  - A task that panics cancels its siblings and the scope reports the panic with its trace.
  - A sibling blocked in a socket accept is cancelled when another task in its scope panics, and the scope returns.
  - Sending a list and then mutating the original leaves the received copy unchanged.
  - A function that spawns without `uses task` is rejected.
  - Thread sanitizer reports nothing across the concurrency conformance suite on Linux.
- Verification: the concurrency chapter of the conformance suite passes on both backends and all three operating systems.

### U20. Effect fakes and deterministic simulation

- Goal: run any code under fake effects and a seeded scheduler, and replay failures exactly.
- Requirements: R23, R24
- Dependencies: U19
- Files: `compiler/vow_test/src/fakes.rs`, `compiler/vow_test/src/sim.rs`, `std/testing/`, `conformance/testing/`
- Approach: per-task handler tables (KTD9). `testing.fake_fs`, `fake_net`, `fake_clock`, `fake_rand`, `fake_env` and `fake_proc` install handlers for a test body. `vow test --sim --seed N` runs tests on a single-threaded seeded scheduler with all effects faked, and records an effect log that `--replay` reproduces.
- Test scenarios:
  - A function that writes a file and reads it back passes under `fake_fs` and leaves the real disk untouched.
  - A test that sleeps for an hour under `fake_clock` finishes instantly.
  - A seeded concurrency bug fails on the same seed every time and on replay.
  - A release build containing no fakes calls the platform layer directly, checked by inspecting the generated IR.
- Verification: the testing chapter of the conformance suite passes.

### PR7: Packages and C interop

Waits on: PR4 (needed before this group can start). Merge order only with PR5 and PR6. This group is a separate PR because the user asked for a loop of PRs with eval checks between them, and package resolution is a self-contained subsystem.

### U21. Packages, lockfile and effect policy

- Goal: dependencies that are deterministic, verifiable and limited by effects.
- Requirements: R12, R13, R26
- Dependencies: U15
- Files: `compiler/vow_pkg/src/manifest.rs`, `compiler/vow_pkg/src/resolve.rs`, `compiler/vow_pkg/src/lock.rs`, `compiler/vow_pkg/src/policy.rs`, `compiler/vow_pkg/src/apidiff.rs`, `compiler/vow_pkg/tests/`
- Approach: `vow.toml` manifest, minimal version selection, `vow.lock` with algorithm-tagged hashes, git and URL sources, and a local cache (KTD10). The policy section caps each dependency's effects, and the checker enforces it across the call graph, including `uses ffi`. Native code is not effect-checked, so a dependency that reaches a bound native function counts as using every built-in effect for policy purposes and must be capped to allow all of them. `vow api --diff` compares public signatures and effects between two versions, and `vow release <version>` runs it against the previous release tag and refuses a version bump smaller than the detected changes require.
- Test scenarios:
  - Two dependencies requiring `^1.2` and `^1.4` of the same package resolve to the lowest version satisfying both, identically on every run.
  - A changed dependency archive whose hash does not match the lockfile fails the build naming the package.
  - A dependency capped at `{fs}` that calls a `uses net` function fails with the call path.
  - `vow add owner/nonexistent` exits with a machine-readable "package not found" error and changes no files.
  - Adding an effect to a public function shows as a breaking change in `vow api --diff`.
  - A dependency capped at `{fs, ffi}` that calls a bound native function fails policy with the call path; the same dependency passes only when its cap allows every built-in effect.
  - `vow release 1.3.0` after a change that adds an effect to a public function of 1.2.0 exits non-zero and names the breaking change; `vow release 2.0.0` succeeds.
- Verification: the packages chapter of the conformance suite passes against a local fixture registry.

### U22. C header import

- Goal: call C libraries from Vow with reviewable bindings.
- Requirements: R14
- Dependencies: U21
- Files: `compiler/vow_ffi/src/`, `compiler/vow_ffi/tests/`, `conformance/ffi/`
- Approach: `vow ffi import header.h` uses `libclang` from the bundled LLVM to write a `.vow` bindings file (KTD11). Bound functions carry `uses ffi`. Strings and lists cross as copies or explicit borrowed views for the duration of a call, and C-owned resources become opaque handles with a drop function.
- Test scenarios:
  - Importing a header with structs, enums, function pointers and constants produces bindings that compile and call a test C library correctly on all three operating systems.
  - Calling a bound function without `uses ffi` is rejected.
  - Passing a Vow string to C and mutating the Vow string afterwards does not change what C saw.
  - A handle's drop function runs exactly once when the last Vow owner goes away.
  - A Linux project that binds the distro's `libsqlite3` links against glibc automatically and runs a query.
  - With SDKs hidden from the runner, importing a header that includes `<stdint.h>` and `<stdio.h>` succeeds using the bundled headers.
- Verification: the FFI chapter of the conformance suite passes on all three operating systems.

### PR8: Standard library

Waits on: PR4 (needed before this group can start). Merge order only with PR5 to PR7. This group is a separate PR because the user asked for a loop of PRs with eval checks between them, and the standard library is the largest single surface agents touch.

### U23. Standard library

- Goal: the library breadth in R15, consistent in style and effects.
- Requirements: R15
- Dependencies: U15
- Files: `std/collections/`, `std/str/`, `std/fmt/`, `std/json/`, `std/regex/`, `std/time/`, `std/fs/`, `std/path/`, `std/proc/`, `std/env/`, `std/net/`, `std/http/`, `std/tls/`, `std/hash/`, `std/cli/`, `std/log/`, `std/rand/`, `std/tests/`
- Approach: written in Vow over the platform layer, extending the `std/core` prelude from U11. Every function's effects are declared. Regex is a linear-time engine; time zones use the platform's database or a bundled copy on Windows; TLS goes through `rustls` in the platform layer. API names follow the prototype's agent-tested choices (`sort_by_key`, `Heap`, `Map.update`, string predicates) where they fit the specification.
- Test scenarios:
  - Each module has tests for its documented behavior, including the empty and error cases.
  - An HTTP server in a test answers a request from the HTTP client over a real loopback socket on all three operating systems.
  - The same HTTP test passes under `fake_net` with no socket opened.
  - JSON round-trips every value in a property test.
  - Regex matching of a pathological pattern finishes in linear time.
- Verification: `vow test std` passes on all three operating systems and both backends.

### PR9: Formatter, language server, incremental cache and test runner

Waits on: PR3 (needed before this group can start: U24 and U25 build on the syntax tree and diagnostics) PR4 (needed before this group can start: U26 and U27 need builds) and PR6 (needed before U27 can start: the contract-mutation runner builds on the effect fakes and simulation in U20). This group is a separate PR because the user asked for a loop of PRs with eval checks between them, and these are developer-facing tools distinct from the compiler core.

### U24. Formatter

- Goal: one canonical layout, reprinted from the syntax tree.
- Requirements: R21
- Dependencies: U7
- Files: `compiler/vow_fmt/src/`, `compiler/vow_fmt/tests/`, `conformance/fmt/`
- Approach: a pretty-printer with line-width-aware layout over the lossless tree; comments attach to their nodes.
- Test scenarios:
  - Formatting every conformance file twice gives the same result as formatting it once.
  - Formatting preserves the parse tree apart from whitespace and trailing commas.
  - A comment between a function's parameters stays attached to the parameter it precedes.
  - A file with a syntax error is left unchanged and the error is reported.
- Verification: the formatting chapter of the conformance suite passes and `vow fmt --check` is clean on `std/`.

### U25. Language server, query CLI and MCP server

- Goal: give editors and agents semantic answers from the same engine.
- Requirements: R20, R27
- Dependencies: U10
- Files: `compiler/vow_lsp/src/`, `compiler/vow_query/src/`, `compiler/vow_lsp/tests/`, `compiler/vow_query/tests/`
- Approach: an LSP server over the query database with diagnostics, hover, definition, references, rename, completion, code actions from fix plans and formatting. `vow query` exposes definition, references, callers, the type at a position, and a function's effects and contracts as JSON. `vow mcp` serves the same operations as MCP tools.
- Test scenarios:
  - After an edit to one function, diagnostics for the file update within 100 ms on a 10k-line project.
  - Rename of a function updates every reference across modules and nothing else.
  - `vow query effects` on a function lists the effects inferred through its whole call graph.
  - The MCP server answers a references request with the same result as `vow query refs`.
- Verification: an LSP protocol test suite passes, and a Claude Code session with the MCP server configured answers a references question with it.

### U26. Persistent incremental cache

- Goal: a build after a small edit reuses all unaffected work, across process restarts.
- Requirements: R17, R20
- Dependencies: U15
- Files: `compiler/vow_db/src/persist.rs`, `compiler/vow_cli/src/cache.rs`, `compiler/vow_db/tests/persist.rs`
- Approach: persist query results and per-function object code keyed by content and compiler version; relink only changed objects.
- Test scenarios:
  - Rebuilding an unchanged project performs no codegen.
  - Editing one function body recompiles exactly one function's object.
  - A cache written by a different compiler version is ignored, not reused.
  - Deleting the cache directory mid-build still produces a correct binary.
- Verification: the incremental-edit gate in U18 passes.

### U27. Test runner: properties and contract mutation

- Goal: tests that agents can trust, including checks on their own contracts.
- Requirements: R23, R25
- Dependencies: U20
- Files: `compiler/vow_test/src/runner.rs`, `compiler/vow_test/src/property.rs`, `compiler/vow_test/src/mutate.rs`, `compiler/vow_test/tests/`
- Approach: `test` blocks with parallel execution, property tests with generated inputs and shrinking, and `vow test --check-contracts`, which mutates each function body and reports contracts that never fail under any mutation or generated input.
- Test scenarios:
  - A property test that fails reports a shrunk minimal input.
  - An `ensures true`-style contract is reported as vacuous.
  - A contract that catches a mutated body is not reported.
  - Test output is available as JSON with per-test status and duration.
- Verification: the testing chapter of the conformance suite passes, including the vacuity cases.

### PR10: Guide and distribution

Waits on: PR5, PR6, PR7, PR8 and PR9 (needed before this group can start: the guide documents and the installers ship all of them). This group is a separate PR because the user asked for a loop of PRs with eval checks between them, and it is the release candidate the full eval measures.

### U28. Guide, AGENTS.md and skill

- Goal: an agent that has never seen Vow can learn it from one document.
- Requirements: R28
- Dependencies: U23, U27
- Files: `docs/guide.md`, `docs/AGENTS-snippet.md`, `docs/skill/SKILL.md`, `compiler/vow_cli/src/guide.rs`, `conformance/guide/`
- Approach: rewrite the guide from the specification, keeping the prototype's "coming from other languages" table and agent-habit notes, under 12,000 tokens. The AGENTS.md snippet tells agents to use `vow check --json`, `vow fix --plan` and `vow query` before grep.
- Test scenarios:
  - Every fenced `vow` block in the guide compiles and runs with its expected output.
  - A token counter fails CI when the guide exceeds 12,000 tokens.
- Verification: CI runs both checks green, and the eval's docs ablation uses this guide.

### U29. Distribution

- Goal: one download per OS with everything inside.
- Requirements: R16
- Dependencies: U16, U22
- Files: `.github/workflows/release.yml`, `dist/install.sh`, `dist/install.ps1`, `dist/LICENSES/`
- Approach: build archives for the six host targets containing `vow`, LLD, the LLVM backend, sysroots with their headers, the platform libraries and `std`. Releases stay private on the private repo; installers fetch with the user's GitHub token. Each bundled component's license is recorded.
- Test scenarios:
  - A clean CI VM on each operating system with no compilers installed downloads the archive and builds, runs and tests a sample project.
- Verification: the clean-VM jobs pass on all three operating systems.

### PR11: Full eval, parity checklist and improvement loop

Waits on: PR10 (needed before this group can start: the eval measures the release candidate). This group is a separate PR because its improvement PRs come from what the eval finds, and the user asked for that loop of PRs.

### U31. Flagship programs written by agents

- Goal: prove depth on real programs, not just tests, with agents doing the writing.
- Requirements: R31, R32
- Dependencies: U18, U28, U29 (specs and acceptance suites are written earlier, in U2)
- Files: `examples/flagship/<program>/`, eval repo `flagship/<program>/{vow,rust,go}/`, eval repo `flagship/README.md`
- Approach: take the five programs whose specs and hidden acceptance suites U2 froze before PR3: a recursive regex file search tool, a JSON HTTP API service backed by SQLite through C interop, a concurrent web crawler with rate limiting, a streaming log processor over multi-gigabyte input, and a TOML-configured CLI with subcommands. For each, fresh agent sessions (Sonnet and Codex) write the Vow, Rust and Go versions from the same spec under the same budget. Record agent turns, tokens, silent bugs, acceptance pass rate, and then the runtime, memory, binary size, build time and startup time of each result, all into the scorecard.
- Test scenarios:
  - Each program's acceptance suite fails on an empty implementation and passes on a reference written by the spec author.
  - The scorecard generator reads every flagship measurement and marks each vector won, tied or lost.
- Verification: all five programs exist in all three languages, every acceptance suite has a recorded result per language and model, and the measurements appear in `SCORECARD.md`.

### U30. Full eval, parity checklist and improvement loop

- Goal: prove the Objective, and keep improving Vow until the Success Criteria hold.
- Requirements: R4, R5, R6, R7, R31, R32
- Dependencies: all previous units, including U31
- Files: `PARITY.md`, `SCORECARD.md`, eval repo `results/v1/`, eval repo `results/v1/README.md`
- Approach:
  1. Port all remaining frozen tasks to Vow and run the full public split on four models at k=5.
  2. Fill in the evidence link for every row of the `PARITY.md` skeleton from U5, each linked to a conformance test, benchmark or eval result, and generate `SCORECARD.md` from the latest measurements. During the loop the agent vectors are computed on the public split and labeled tuning-set results; only the single held-out run in step 5 fills the frozen held-out rows that decide R32 and the Success Criteria. Every losing or tied scorecard vector is a failure pattern for step 3.
  3. For each failure pattern the public split shows (a confusing diagnostic, a missing library function, a guide gap, a slow path), open a Vow PR with a conformance test, merge it after CI, and re-run the affected family. Improvement PRs cite only public-split failures.
  4. Repeat until the Success Criteria hold on the public split or the user stops the run, recording each iteration's scores in the ledger as tuning-set results.
  5. Then run the held-out split once, on the final version, and report it separately. Its results decide the Success Criteria and are never used to tune Vow; if they miss, step 3 continues on public-split evidence only.
- Test expectation: none for this unit's own files. Each improvement PR it opens carries its own tests.
- Verification: the ledger shows the Success Criteria met on the held-out split under the frozen headline metric, and every `PARITY.md` row has a working link, and `SCORECARD.md` shows Vow winning every vector against both Rust and Go.

---

## Verification Contract

| Gate | Command or check | Applies to |
| --- | --- | --- |
| Rust unit and integration tests | `cargo test --workspace` | every Vow PR |
| Lint | `cargo clippy --workspace --all-targets -- -D warnings` | every Vow PR |
| Conformance runner | runner gates against `conformance/expected-fail.toml` | every Vow PR from PR2 |
| Conformance, both backends | `vow test conformance --backend cranelift` and `--backend llvm`, against `expected-fail.toml` | from PR4 (LLVM from PR5) |
| Three-OS CI | `ci.yml` matrix on `ubuntu-latest`, `macos-latest`, `windows-latest` | every Vow PR |
| Leaks and sanitizers | leak checker on all conformance programs; thread sanitizer on the concurrency chapter (Linux) | from PR4 |
| Backend differential fuzzing | `fuzz.yml` per-PR seed range | from PR5 |
| Performance | `bench.yml` gates from U18, enabled in stages | compute and fresh-build gates from PR5; concurrency from PR6; JSON and HTTP from PR8; edit latency from PR9; full suite from PR10 |
| Formatting | `vow fmt --check std conformance` | from PR9 |
| Guide | guide examples run; token budget under 12,000 | from PR10 |
| Clean install | clean-VM jobs from U29 | PR10 onward |
| Eval smoke | `harness/run.py --suite smoke --lang vow` shows no drop against the last merged score; a drop means a Fisher exact test at p < 0.05 on pass counts at the same trial count | every Vow PR from PR5 |
| Parity and scorecard audit | after each PR group merges, a Codex session that did not build that group picks claimed `PARITY.md` rows and scorecard wins at random, writes its own Vow program or measurement for each, and records pass or fail in the ledger; a failed claim reverts the row to unproven | every Vow PR group from PR3 |
| Status reports | every progress report states counts, not adjectives: conformance tests passing out of total, `PARITY.md` rows proven out of total, scorecard vectors won out of total | every report |
| Eval audits | the user's eval tool pre-audit before each scored run and post-audit after | PR1, the PR5 scored checkpoint, PR11 and every full run |

---

## Definition of Done

- Every unit's Verification holds, CI is green on all three operating systems for every merged PR, and `conformance/expected-fail.toml` is empty.
- The Success Criteria, R31 and R32 hold, recorded in the eval ledger, or the user has stopped the run.
- Every `PARITY.md` row links to evidence, and every `SCORECARD.md` vector shows Vow beating Rust and Go.
- Both repos and every artifact remain private.
- Code from abandoned approaches, spikes and experiments is removed from the final diff; the linking spike in U15 is either promoted to the real implementation or deleted.
- The prototype is reachable only through the `v0-prototype` tag.

---

## Open Questions

- User gate, not blocking: whether and when to make Vow or its eval public. Nothing in this plan publishes anything.

### From document review

- Risk: shipping macOS `libSystem` text stubs and macOS libc headers depends on Apple's license terms, which the license assumptions do not yet cover. U29 records the basis or narrows what is shipped.
- Risk: the task-author agent is a Claude model, like three of the four evaluated models, which could favor those models in the established languages.
- Risk: stackful task coroutines must handle Windows stack probes and the frame-pointer crash traces on both backends.
- Risk: R18's faster-than-Go rule covers HTTP and the concurrent pipeline, where values sent across tasks switch to atomic counts; no U16 optimization yet targets cross-task reference-count cost, so those two benchmarks are the likeliest to fail the PR10 gate.
- Risk: on macOS and Windows, hello-world startup for Vow and Rust sits near the process-exec floor, so the startup vector may not separate them there.
- Note: U13 starts early in its own session; the reference-count cell header layout and the C ABI for alloc, dup, drop, is-unique and mark-shared must be pinned in spec chapter 03 before U12 and U13 build against it.
- Deferred: whether aarch64 Windows is a Cranelift dev-build target or routes through LLVM; no CI runner exercises it yet.

### Deferred to Implementation

- The exact Salsa version to pin.
- Whether the time zone database is bundled on every OS or only on Windows.
- The final eval repo name, if the user prefers another.
- Whether Codex runs inside the same container image as Claude Code or needs its own.

---

## Sources and Research

- Prototype: tag `v0-prototype` of `mvanhorn/vow` (README results, `eval/`, `eval/hazards/`, `bench/compare/`), and `docs/plans/2026-11-26-001-feat-vow-agent-language-plan.md`.
- Salsa and one engine for CLI and language server: https://astral.sh/blog/ty, https://rust-analyzer.github.io/blog/2023/07/24/durable-incrementality.html, https://docs.rs/crate/salsa/0.28.1
- Perceus, frame-limited reuse and Lean 4 reference counting: https://www.microsoft.com/en-us/research/publication/perceus-garbage-free-reference-counting-with-reuse/, https://www.microsoft.com/en-us/research/uploads/prod/2023/07/flreuse.pdf, https://arxiv.org/pdf/1908.05647v2.pdf, https://lean-lang.org/doc/reference/4.36.0/Run-Time-Code/Reference-Counting/
- Cranelift status and limits: https://goals.rust-lang.org/2026/improve-cg_clif-performance.html
- Bundled LLD precedent: https://blog.rust-lang.org/2025/09/01/rust-lld-on-1.90.0-stable
- Swift region isolation soundness issues: https://github.com/apple/swift-evolution/blob/main/proposals/0414-region-based-isolation.md
- Agent eval design: Terminal-Bench 2.0 https://arxiv.org/pdf/2601.11868, SWE-bench Pro https://arxiv.org/pdf/2509.16941, Multi-SWE-bench https://arxiv.org/pdf/2504.02605, Aider polyglot https://aider.chat/2024/12/21/polyglot.html, tau-bench pass^k https://arxiv.org/pdf/2406.12045, no-resource languages https://arxiv.org/pdf/2606.16827
- Agent-first language landscape: Vera https://github.com/aallan/vera, Zero coverage https://www.infoq.com/news/2026/08/vercel-ships-zero-ai/, Mog https://github.com/voltropy/mog, MoonBit 1.0 https://pandaily.com/idea-moonbit-1-0-programming-language-ai-agents
- Vacuous specifications: https://arxiv.org/pdf/2611.05590, https://arxiv.org/pdf/2505.23135
- Packages and supply chain: Go checksum database https://golang.org/design/25530-sumdb, slopsquatting https://www.infoworld.com/article/4200884/top-ais-invent-same-fake-pypl-and-npm-package-names, Austral capabilities https://borretti.me/article/how-capabilities-work-austral, Capslock https://security.googleblog.com/2023/09/capslock-what-is-your-code-really.html
- C header import state of the art: https://github.com/Vexu/arocc, https://ziggit.dev/t/translate-c-failure-after-upgrade-to-0-16/15067
