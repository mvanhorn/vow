# 14. Testing and fakes

## 14.1 Test blocks

```vow
fn double(x: Int) -> Int {
    x * 2
}

test "double" {
    assert_eq(double(4), 8)
    assert(double(-1) < 0, "negatives stay negative")
}
```

A `test "name" { ... }` item declares a test. Tests live in any module, next to the code they test, and may use the module's private items. They are compiled only by `vow test`; `vow build` and `vow run` ignore them. Test names are unique within a module (E0202).

A test body may use every effect without declaring it. A test passes when its body returns; it fails when it panics. A test body may end in `?` expressions by declaring a result type: `test "parse" -> Result[(), Str] { ... }` fails when it returns `Err`, printing the error.

## 14.2 Assertions

Tests use the assertions of 10.6. They are ordinary panics, so a failed assertion in a helper function called by a test fails that test with the helper's location in the trace.

## 14.3 Running tests

`vow test [path]` compiles the package or file at `path` (default: the current directory) with its tests and runs them. Each test runs isolated: a panic, deadlock or `proc.exit` in one test fails only that test, and no state other than the real file system and network outside fakes is shared between tests. Tests may run in parallel; the report is printed in a stable order regardless.

`--filter text` runs only tests whose name contains `text`. `--backend`, `--release` and the other build options of 16.12 apply.

The plain report goes to standard output. It lists one line per test, `test <name> ... ok` or `test <name> ... FAILED`, in order of module path and then position in the module. When any test failed, a blank line and `failures:` follow, then for each failed test a blank line, `--- <name>`, and its panic report (10.5) plus any lines specific to the kind of test (14.4, 14.7). Last come a blank line and the summary `result: <passed> passed, <failed> failed`:

```text
test double ... ok
test parse empty ... FAILED

failures:

--- parse empty
panic: assertion failed: left == right
  left: Err(Empty)
 right: Ok(0)
  at test "parse empty" (src/parse.vow:31:5)

result: 1 passed, 1 failed
```

Standard output and standard error written by a passing test are not shown; for a failing test they are printed after `--- <name>` and before its panic report. The exit code is 0 when every test passes and 1 when any fails. When the filter matches no test, the report is the line `no tests matched` followed by `result: 0 passed, 0 failed`, and the exit code is 1.

## 14.4 Property tests

A test may take parameters, written after `for`:

```vow
test "reverse twice" for (xs: [Int]) {
    assert_eq(xs.reversed().reversed(), xs)
}
```

The runner calls the body with generated values for each parameter, 100 cases by default (`--cases N`). Each parameter type must implement `Arbitrary` (7.7, E1101); the standard library implements it for every built-in type and the structural derivation (7.8) covers structs, enums and tuples of such types.

Generation is deterministic: the seed is derived from the test's name unless `--seed N` is given. When a case fails, the runner shrinks the failing input using `Arbitrary.shrink` until no smaller input fails, and reports the minimal input after the panic report:

```text
minimal input: xs = [0, -1]
seed: 1734
```

A property test's `requires`-style preconditions are written with `testing.assume(cond)`, which discards the case when `cond` is false. A test that discards more than 90% of its cases fails with `too many discarded cases`.

## 14.5 Effect fakes

The `testing` module replaces an effect's handler (8.8) for the duration of a call, with no change to the code under test:

```vow
import fs
import testing

fn shout(src: Str, dst: Str) -> Result[(), fs.FsError] uses fs {
    let text = fs.read(src)?
    fs.write(dst, text.to_upper())
}

test "shout writes the uppercased file" {
    var disk = testing.FakeFs.new()
    disk.add_file("/in.txt", "hi")
    let r = testing.fake_fs(inout disk, fn() => shout("/in.txt", "/out.txt"))
    assert_eq(r, Ok(()))
    assert_eq(disk.file("/out.txt"), Some("HI"))
}
```

`testing.fake_<effect>(inout fake, body)` installs `fake` as the handler of that effect for the current task and every task spawned during `body`, calls `body`, and returns its result. When the call returns, `fake` holds the fake's final state. The fakes are:

| Function | Fake type | Behavior |
| --- | --- | --- |
| `fake_fs` | `FakeFs` | an in-memory file system starting with the files added to it; paths use `/` on every OS |
| `fake_net` | `FakeNet` | an in-memory network: listeners and connections inside the fake talk to each other; `add_response` scripts HTTP responses by method and URL; connecting elsewhere fails with `ConnectionRefused` |
| `fake_clock` | `FakeClock` | time starts at the `DateTime` given to `FakeClock.at(...)` and moves only when the program sleeps, waits on a timer, or calls `advance(d)`; sleeping returns immediately after moving the clock; `now()` reads the fake time |
| `fake_rand` | `FakeRand` | a deterministic generator from `FakeRand.seeded(n)` |
| `fake_env` | `FakeEnv` | environment variables, arguments and current directory from the values given |
| `fake_proc` | `FakeProc` | scripted processes: `on("git", ["status"], exit: 0, stdout: "...")`; any other command fails with `NotFound`; `proc.exit(n)` ends the body with `ProcExit(n)` instead of the process |
| `fake_io` | `FakeIo` | standard input from `FakeIo.with_stdin(text)`; standard output and error captured into the fake, read with `stdout()` and `stderr()` |

Fakes compose by nesting calls. Every fake records the operations performed on it, available as `fake.log()` (14.6).

The `ffi` effect cannot be faked (8.8).

## 14.6 Recording and replay

`vow test --record <dir>` writes, for each test, the log of every effect operation it performed, as JSON lines in `<dir>/<test name>.jsonl`. Each line holds the effect, the operation, its arguments and its result, in order. `vow test --replay <dir>` runs each test with handlers that return the recorded results instead of performing the operations. When a replayed test performs an operation that differs from the next recorded one, it fails with:

```text
panic: replay diverged at operation 7: expected fs.read_file("/a"), got fs.write_file("/a", ...)
```

Replay lets a test that talked to a real service run later, offline, with identical inputs.

## 14.7 Deterministic simulation

`vow test --sim --seed N` runs every test on a single operating-system thread under a scheduler that chooses which ready task runs at each park point (13.9) from a generator seeded with `N`. Every effect is faked with default fakes: an empty `FakeFs`, a `FakeClock` at 2000-01-01T00:00:00Z whose time jumps to the next timer whenever every task is waiting on one, `FakeRand.seeded(N)`, an empty `FakeEnv`, an empty `FakeNet`, an empty `FakeProc` and an empty `FakeIo`. Fakes a test installs itself take precedence.

Under simulation, a run is a function of the program, the seed and the test's inputs: the same seed produces the same schedule, the same effect results and the same output on every run and every operating system. A failing test reports its seed and the command that repeats it:

```text
seed: 42
rerun: vow test --sim --seed 42 --filter "transfer is atomic"
```

`--sim --seeds N` runs each test under seeds `0` to `N - 1` and stops at the first failure. `--sim` combined with `--record` records the schedule as well as the effects, and `--replay` of that recording repeats the run exactly.

## 14.8 Contract vacuity checking

`vow test --check-contracts` finds contracts (chapter 9) that can never fail:

- For each `ensures` clause of a function that the tests call, the runner builds mutants of the function's body (replacing operators, adding or subtracting one from integer constants and results, swapping branches, deleting statements, returning a default value) and runs the tests that call the function, plus generated inputs that satisfy its `requires` clauses. An `ensures` clause is vacuous when no mutant and no input makes it fail.
- A `requires` clause is vacuous when no generated value of the parameter types falsifies it.

Each vacuous clause is reported as warning W0005 with its location and the reason, on standard error in the form of 16.4 (and in the JSON report, 14.9); the test report on standard output is unchanged. Clauses that fail under some mutant are not reported. The exit code is 0 unless `--deny-vacuous` is given, in which case any vacuous clause makes it 1. A mutant that makes the tests loop is stopped after a time limit and counts as caught.

## 14.9 JSON output

`vow test --json` prints one JSON document:

```json
{
  "schema": 1,
  "tests": [
    { "name": "double", "module": "src/math.vow", "status": "passed", "duration_ms": 1 },
    { "name": "parse empty", "module": "src/parse.vow", "status": "failed", "duration_ms": 3,
      "panic": { "message": "assertion failed: left == right", "trace": [ { "function": "test \"parse empty\"", "file": "src/parse.vow", "line": 31, "column": 5 } ] },
      "stdout": "", "stderr": "", "seed": null, "minimal_input": null }
  ],
  "passed": 1,
  "failed": 1,
  "vacuous_contracts": []
}
```

`status` is `passed`, `failed` or `skipped`. `vacuous_contracts` lists the W0005 findings of 14.8 in the diagnostic form of 16.5.
