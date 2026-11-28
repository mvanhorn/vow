# 10. Errors and panics

## 10.1 Errors are values

Vow has no exceptions and no null. A function that can fail returns `Result[T, E]`; a value that may be absent has type `T?`. Error types are ordinary types, usually enums:

```vow
enum ParseError {
    Empty,
    BadNumber(Str),
}
```

The standard library's error types implement the `Error` interface (7.7), whose `message()` gives a one-line description. Programs may implement it for their own error types; nothing requires it.

A panic (10.4) is not an error value. It signals a bug or a broken contract, and it ends the program.

## 10.2 Results must be used

Discarding a `Result` is rejected (E0306, 4.1). The ways to use one are: match on it, propagate it with `?`, convert it with a method (`ok()`, `or(...)`, `map_err(...)`), unwrap it (`unwrap()`, `expect(msg)`), or discard it deliberately with `let _ = ...`.

## 10.3 The ? operator

`expr?` applies to a value of type `Result[T, E]` or `T?`:

- On `Ok(v)` or `Some(v)` it evaluates to `v`.
- On `Err(e)` it returns `Err(e2)` from the enclosing function, where `e2` is `e` converted to the function's error type: `e` itself when the types are equal, otherwise `F.from(e)` when the function's error type `F` implements `From[E]` (7.7); when `F` is a type parameter, only a bound `F: From[E]` shows that (7.2).
- On `None` it returns `None` from the enclosing function.

`?` on a `Result` requires the enclosing function (or closure) to return a `Result` whose error type is `E` or implements `From[E]`; `?` on an option requires it to return an option. Any other use is rejected (E0309), and the diagnostic suggests `ok_or(...)` to turn an option into a result, or `.ok()` for the reverse.

When the enclosing function has `ensures` clauses, an early return through `?` checks them like any other return (9.4).

## 10.4 Panics

A panic stops the program because something that must not happen happened. These operations panic, with these messages:

| Cause | Message |
| --- | --- |
| `panic(msg)` | `msg` |
| `todo()` | `not yet implemented` |
| `unreachable()` | `entered unreachable code` |
| integer overflow | `integer overflow` |
| integer division or remainder by zero | `division by zero` |
| bad shift amount | `shift out of range` |
| list index out of range | `index 5 out of bounds for length 3` |
| bad slice range | `slice 2..7 out of bounds for length 4` |
| string slice inside a character | `slice 0..1 is not on a character boundary` |
| missing map key | `key not found: "k"` (the key's printed form) |
| `unwrap()` on `None` | `unwrap on None` |
| `unwrap()` on `Err(e)` | `unwrap on Err: <printed form of e>` |
| `expect(msg)` on `None` or `Err` | `msg` |
| failed `requires` / `ensures` | `requires failed: <clause>` / `ensures failed: <clause>` (9.4) |
| failed assertion | 10.6 |
| float to integer conversion of NaN or out-of-range value | `float out of range for Int` |
| integer conversion that does not fit | `value out of range for Int32` (the target type) |
| deadlock | `deadlock: every task is blocked` (13.10) |
| stack exhaustion | `stack overflow` |
| memory exhaustion | `out of memory` |
| more copies of one value than the implementation can count | `reference count overflow` (3.12) |

Stack exhaustion is checked when a function is entered, so deep recursion panics with `stack overflow` instead of crashing. How deep calls can nest depends on the implementation and on the size of each frame: a native program's main thread has an 8 MiB stack on every operating system, and the reference interpreter allows 100,000 nested calls. Either allows at least 10,000 nested calls of any function whose frame is not unusually large. An overflow the entry check cannot see, such as a single frame larger than the space the check keeps in reserve, still panics with `stack overflow` and exits with 101, but its report may have no trace lines.

Panics cannot be caught. The test runner contains each test's panics so that one failing test does not stop the others (14.3), and a task scope propagates a child's panic to its parent (13.7).

## 10.5 Panic output and exit code

A panic writes a report to standard error and ends the process with exit code 101. Buffered standard output is flushed first. The report is:

```text
panic: <message>
  at <function> (<file>:<line>:<column>)
  at <function> (<file>:<line>:<column>)
  ...
```

The first line is exactly `panic: ` followed by the message. Each following line names one Vow function on the call stack, innermost first, with the source location of the call or operation in that function. Paths are relative to the package root (11.2) or, for a single-file program, the file's directory; standard library frames show `std/<module>.vow`. Methods are written `Type.method`, closures `<closure in f>`, and test bodies `test "name"`. The trace is produced on every operating system and by both backends (16.12), from line tables the compiler embeds; it does not depend on debug info or a debugger.

A trace of more than 32 frames, such as the trace of a stack overflow, shows the innermost 16 frames, then a line `  ...`, then the outermost 16 frames.

A panic inside a task adds a line `  in task spawned at <file>:<line>:<column>` after the frames of that task, then continues with the frames of the task that started the scope (13.7).

`NO_COLOR` and terminal detection do not change the report's text.

## 10.6 Assertions

`assert(cond)` panics with `assertion failed: <cond>`, where `<cond>` is the source text of the condition. `assert(cond, message)` panics with `assertion failed: <message>`. `assert_eq(left, right)` requires both arguments to have the same type implementing `Eq` and `Show`, and panics with:

```text
assertion failed: left == right
  left: <printed form>
 right: <printed form>
```

`assert_ne` is the same with `!=`. Assertions run in every build mode, including release builds with `--unchecked-contracts`.

`assert` is a built-in form rather than an ordinary function, because its message includes source text; its one- and two-argument forms are the only overload in the prelude.

## 10.7 main and errors

`main` may return `Result[(), E]` (6.9). An `Err` from `main` is an orderly failure: it prints `error: <e>` to standard error and exits with code 1, without a stack trace.
