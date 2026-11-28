# Conformance suite

These tests define what a correct Vow compiler does. Every test cites the sections of the [specification](../spec/README.md) it checks, and the runner reports results per section and per target. Any compiler that implements the command-line contract below can be checked against the suite.

## Running

```
cargo build --workspace
target/debug/vow-conformance
```

The runner finds the suite by walking up from the current directory to `conformance/expected-fail.toml`, reads the spec from `spec/` next to it, and runs the `vow` binary built next to itself. Options:

| Option | Meaning |
| --- | --- |
| `--vow <path>` | the compiler to test |
| `--suite <dir>`, `--spec <dir>` | the suite and spec directories |
| `--target <name>` | run one target: `cranelift`, `llvm`, `check` or `fmt` (repeatable) |
| `--filter <text>` | run only tests whose id contains `text` |
| `--bless` | rewrite `.out` files from the output of runs that exit with the expected code |
| `--json` | print the report as JSON |
| `--jobs <n>` | parallel jobs (default: the number of CPUs) |
| `--lint-only` | check the suite and `expected-fail.toml` without running anything |

The exit code is 0 when the run matches `expected-fail.toml` exactly, 1 otherwise, and 2 for a usage error.

## Layout

| Directory | Holds |
| --- | --- |
| `run/` | programs whose output, exit code and standard error are checked |
| `errors/` | programs that must be rejected with the given diagnostics |
| `accepts/` | `// mode: check` programs the checker must accept, usually the near-miss twin of a test in `errors/` |
| `fmt/` | formatter inputs and their canonical form |
| `concurrency/`, `testing/`, `modules/`, `packages/`, `ffi/` | tests of those chapters, of any kind |

A test is a `.vow` file, or a directory. A directory holding `main.vow` is one test whose other files are its modules. A directory holding `vow.toml` is a package test whose entry is `src/main.vow`; packages nested inside it, such as path dependencies, belong to the same test. Every other directory only groups tests. A test's id is its path relative to this directory.

## Test format

Directives are comments of the form `// key: value`, read from anywhere in the test's main file:

| Directive | Meaning |
| --- | --- |
| `// spec: 4.3, 10.4` | required: the sections the test checks |
| `// exit: N` | program, test and command kinds only: expected exit code (default 0) |
| `// stderr: text` | program, test and command kinds only: standard error must contain `text`; repeatable. A test expecting exit code 101 must have one, naming the panic |
| `// args: ...` | extra compiler arguments |
| `// mode: test` | run through `vow test` instead of `vow run` |
| `// mode: check` | only type-check: the test passes when `vow check` reports exactly the `// error:` (and any `// warning:`) directives, none for a program the compiler must accept |
| `// timeout: N` | seconds before the test is killed (default 60) |
| `// error: E0404 @9-14` | on the line where the diagnostic's primary span starts: the code, then `@` and the span's first and end columns. A span that ends on a later line is written `@9-12:3` (end line 12, end column 3). Several may be listed with commas. A directive without its span is rejected |
| `// warning: W0002 @19-22` | the same, for a warning. A test that expects an error and has no `// warning:` directive ignores warnings; a test that expects no error, or has a `// warning:` directive, must list every warning |
| `// command: args` | run `vow args` in a scratch copy of the test directory instead of the usual invocation (see below) |
| `// stdout: text` | command tests only: standard output must contain `text`; repeatable |
| `// unchanged: file` | command tests only: the command must leave `file` as it was; repeatable |
| `// contains: file text` | command tests only: after the command, `file` must contain `text`; repeatable |
| `// previous-release: tag dir` | command tests only: before the command runs, the copy becomes a git repository whose commit tagged `tag` holds the contents of `dir`, followed by a commit of the rest of the test |
| `// message: text` | diagnostics tests only: the message, a note or a fix of some reported diagnostic must contain `text`; repeatable |

In a package test, a `vow.toml` may hold `# error:` and `# warning:` directives in TOML comments, for diagnostics whose primary location is in the manifest; the columns count from the start of the manifest line.

Sidecar files sit next to the main file with the same stem: `<stem>.out` holds the expected standard output and `<stem>.in` the standard input. Output is compared after converting `\r\n` to `\n`.

## Kinds and targets

| Kind | When | Targets | Invocation |
| --- | --- | --- | --- |
| program | no `// error:` and no `// mode:` | `cranelift`, `llvm` | `vow run --backend <b> [args] <path>` |
| test | `// mode: test` | `cranelift`, `llvm` | `vow test --backend <b> [args] <path>` |
| diagnostics | any `// error:` directive, or `// mode: check` | `check` | `vow check --json [args] <path>` |
| formatting | under `fmt/` | `fmt` | `vow fmt --print [args] -`, input on standard input |
| command | a `// command:` directive, in a directory test | `check` | `vow <command>` with the scratch copy as working directory |

A command test checks the toolchain commands of chapter 12 (`vow add`, `vow api`, `vow release`, `vow build --locked`). It passes when the exit code matches, standard output equals the `.out` file when there is one, every `// stdout:` and `// stderr:` fragment appears, every `// unchanged:` file is byte for byte as before, and every `// contains:` text is in its file.

A program or test passes when standard output equals the `.out` file, the exit code matches, and every `// stderr:` fragment appears.

A diagnostics test passes when:

- the diagnostics reported (by severity, code, file and full span) are exactly the ones the directives list. Warnings are compared when the test expects no error, so a program under `accepts/` fails on any warning it does not list, and when the test has a `// warning:` directive;
- `vow check` exits with 1 when it reports an error and 0 otherwise (16.6), never 3;
- the document's `errors` and `warnings` counts match the list when it is not truncated (16.5);
- every message is non-empty and starts lowercase (16.1), and every `// message:` fragment appears in some message, note or fix;
- every fix has safety `safe` or `suggestion`, a message, and edits that do not overlap (16.7);
- applying every safe fix to a copy of the test and checking it again removes each fixed error and introduces no new one (16.7).

A formatting test passes when the output equals the `.out` file and, when the formatter exits with 0, formatting that output again changes nothing.

`vow check --json` must print one JSON document holding `diagnostics`, each with `code`, `severity` and `primary` with `file` and `line` (16.5).

## Expected failures

`expected-fail.toml` lists, per target, the spec sections and test ids that are allowed to fail:

```toml
[cranelift]
sections = ["13", "18"]
tests = ["run/std_json.vow"]
```

A section entry covers every test that cites that section or a section under it: `"8"` covers tests citing `8.3`. The run passes only when every listed test fails and every other test passes, so a compiler change that makes a listed test pass fails the run until its entry is removed. Remove entries as chapters land, and add a test id rather than a whole section when only one test of a working section is still failing.

The runner's lint fails the run when a test has no `// spec:` directive or cites a section that is not in the specification, when a chapter has no test, and when an entry in `expected-fail.toml` matches no test on its target.

## Adding a test

1. Write the test under the directory for its kind, with a `// spec:` directive naming the sections it checks.
2. Write its `.out` file by hand from the specification. `--bless` is for updating outputs after a deliberate change, never for writing new expectations from the compiler.
3. Run `target/debug/vow-conformance --filter <name>` and, if the feature is not built yet, make sure its section is listed in `expected-fail.toml`.
