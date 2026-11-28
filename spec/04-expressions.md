# 4. Expressions and statements

## 4.1 Blocks and statements

A block is a sequence of statements in braces. Its value is the value of its last statement when that statement is an expression; otherwise the block has type `()`. A block that ends in an expression of type `Never` has type `Never`.

Statements are: `let` and `var` declarations, assignments (3.3), expression statements, and items that are allowed in blocks (none in Vow 1.0: functions, structs and other items appear only at the top level of a module).

An expression statement that is not the last statement of its block may have any type, and its value is discarded, with two exceptions that are errors because the discard is almost always a mistake:

- Discarding a value of type `Result[T, E]` is rejected (E0306), because it silently drops an error. Write `let _ = f()` to discard deliberately, or handle the error.
- Discarding a value that was computed without any other effect is rejected (E0310): a literal, a variable, an operator expression, or a call to a function that has no effects, no `inout` parameters and a non-`()` return type. `s.trim()` as a statement does nothing; the diagnostic names the mutating counterpart when one exists (`sort` for `sorted`). Functions annotated `@discardable` (6.8) are exempt.

`xs.pop()` as a statement is allowed: it changes `xs` through `inout self`, and discarding the popped value is deliberate.

## 4.2 Literals and constructors

| Form | Example |
| --- | --- |
| integer, float, string, `true`, `false`, `()` | chapter 1 |
| tuple | `(1, "a")` |
| list | `[1, 2, 3]`, `[]` |
| map | `{"a": 1}`, `{}` |
| struct | `Point { x: 1, y: 2 }` |
| struct with field shorthand | `Point { x, y }` uses variables `x` and `y` |
| struct update | `Point { x: 5, ..p }` copies the other fields from `p` |
| enum variant | `Shape.Circle(1.0)`, `Circle(1.0)`, `None` |
| closure | `fn(x) => x + 1` (6.6) |

A struct literal must give every field exactly once, unless it ends with `..base` (E0320 for missing fields, E0210 for duplicates, E0314 for unknown fields). Map literals use `:` between key and value (E0124 for `=` or `=>`).

Trailing commas are allowed in every comma-separated list.

### 4.2.1 Struct literals in conditions

In the condition of `if` and `while`, the scrutinee of `match`, and the iterable of `for`, `Name {` begins a struct literal only when it is followed by `ident:` or `..`. Any other `Name {` is the name followed by the block. Field shorthand therefore needs parentheses in those positions: `if p == (Point { x, y }) { ... }`.

## 4.3 Operators and precedence

From highest to lowest precedence:

| Level | Operators | Associativity |
| --- | --- | --- |
| 1 | postfix: call `f(x)`, index `a[i]`, field `.name`, method call `.m(x)`, `?` | left |
| 2 | prefix `-`, `!` | right |
| 3 | `*` `/` `%` | left |
| 4 | `+` `-` | left |
| 5 | `<<` `>>` | left |
| 6 | `&` | left |
| 7 | `^` | left |
| 8 | `\|` | left |
| 9 | `==` `!=` `<` `<=` `>` `>=` | none |
| 10 | `&&` | left |
| 11 | `\|\|` | left |
| 12 | `..` `..=` | none |

Comparisons do not chain: `a < b < c` is rejected (E0121). Ranges do not chain. Parentheses group as usual.

Operators on user types are provided by the operator interfaces (7.7): `+` calls `Add.add`, `==` calls `Eq.eq`, `<` calls `Ord.cmp`, and so on. An operator applied to a type that does not implement its interface is rejected (E0307).

## 4.4 Arithmetic

`+`, `-`, `*`, `/` and `%` apply to two operands of the same numeric type; mixing types is rejected (E0301) with a fix that inserts the conversion. `+` also concatenates two `Str` values and two lists.

On integer types:

- A result outside the type's range panics with `integer overflow` (10.4).
- `/` divides and truncates toward zero; `%` is the remainder with the sign of the dividend, so `-7 / 2 == -3` and `-7 % 2 == -1`. A zero divisor panics with `division by zero`. `Int.MIN / -1` overflows and panics.
- `&`, `|`, `^` are bitwise and, or and exclusive or. Prefix `!` on an integer is bitwise not. `<<` and `>>` shift; `>>` is arithmetic on signed types and logical on unsigned types. A shift amount that is negative or not less than the type's bit width panics with `shift out of range`.
- Unary `-` on an unsigned type is rejected (E0303).

Wrapping, checked and saturating arithmetic are methods: `a.wrapping_add(b)`, `a.checked_add(b)` (returns `T?`), `a.saturating_add(b)`, and likewise for `sub`, `mul`, `div`, `rem`, `shl`, `shr`, `neg`. For the shifts, `wrapping_shl(n)` and `wrapping_shr(n)` take `n` modulo the type's bit width (so `Int8(1).wrapping_shl(10)` is 4 and `16.wrapping_shr(-1)` shifts by 63); `checked_shl` and `checked_shr` return `None` when `n` is negative or not less than the bit width, and otherwise shift with bits shifted out lost; `saturating_shl` and `saturating_shr` give 0 (or -1 for a negative value shifted right) when `n` is at least the bit width. `checked_rem` returns `None` for a zero divisor and for `MIN.checked_rem(-1)`, the case where `%` panics.

On float types the operators follow IEEE 754 (2.3); `%` is the IEEE remainder with the sign of the dividend (as C's `fmod`).

## 4.5 Comparison and logic

`==` and `!=` require both operands to have the same type implementing `Eq`; `<`, `<=`, `>`, `>=` require `Ord` (E0304). Structural equality and ordering are derived for tuples, lists, options, results, structs and enums when their parts support them (7.8). Comparing values of different types is rejected (E0304), including `Int` with `Float`.

`&&` and `||` short-circuit and take `Bool` operands. `!` negates a `Bool`.

## 4.6 Ranges

`a..b` is the half-open range from `a` up to but excluding `b`; `a..=b` includes `b`. Both operands have the same integer type. A range is a value of type `Range[T]`, which is iterable (7.9) and usable as a list or string slice index (4.7). A range whose end is below its start is empty. `(0..n).step(k)` iterates every `k`th value; `(0..n).rev()` iterates backwards.

## 4.7 Indexing and slicing

`xs[i]` reads element `i` of a list, counting from zero, and panics with `index i out of bounds for length n` when `i` is negative or not below the length. `xs.get(i)` returns `T?` instead.

`xs[a..b]` and `xs[a..=b]` return a list holding that part of `xs`. It is an independent value, but it shares storage with `xs` until either is written, so slicing copies no elements, unless the element type contains a handle, in which case the selected elements are copied (3.11). The range must lie within `0..=xs.len()` and must not be decreasing, or the expression panics with `slice a..b out of bounds for length n`, the range written as in the expression (`slice 0..=5 out of bounds for length 2` for `xs[0..=5]`). An inclusive range is checked as written, so `xs[0..=Int.MAX]` panics with that message rather than overflowing.

`s[a..b]` on a `Str` slices by byte offset (2.5) with the same bounds rule, and additionally panics with `slice a..b is not on a character boundary` when either end splits a scalar value. `s[i]` with a single integer is rejected (E0318) with a fix suggesting `s.char_at(i)` or `s[i..i + 1]`.

`m[k]` reads the value for key `k` of a map and panics with `key not found: <k>` (the key in printed form) when it is missing. `m.get(k)` returns `V?`.

Indexing any other type is rejected (E0318) unless it implements the `Index` interface (7.7).

## 4.8 Calls, fields and methods

`f(a, b)` calls a function value or named function. The number of arguments must match (E0302) and each argument must have its parameter's type (E0301).

An argument may carry the parameter's name as a label, `clamp(x, lo: 0, hi: 10)`. Labels are optional. A label that does not match the parameter in that position is rejected (E0317); labels cannot reorder arguments.

`v.name` reads a field of a struct or tuple. `v.m(args)` calls the method `m` whose receiver type matches `v` (6.5), looked up first among the type's own methods and then among the methods of interfaces in scope that the type implements; an ambiguity between two interfaces is rejected (E0222) with a fix that qualifies the call as `Interface.m(v, args)`. An unknown field is rejected (E0314); an unknown method (E0316) lists close matches, and names the Vow method for common names from other languages (`length` to `len`, `unwrap_or` to `or`, `iter().map` to `map`). `xs.append(x)` with one element, which is `push`, is a type mismatch (E0301) that names `push`.

`Type.f(args)` calls an associated function (6.5), such as a constructor `Point.origin()`.

## 4.9 if

```vow
let kind = if n < 0 { "negative" } else if n == 0 { "zero" } else { "positive" }
```

`if` is an expression. Both branches must have the same type, or one must have type `Never`. Without `else`, the `if` has type `()` and its block must have type `()`.

`if let pattern = expr { ... } else { ... }` runs the first block with the pattern's bindings when the value matches, and the `else` block otherwise. `if let` conditions may be joined with `&&` to other conditions and other `if let` conditions; bindings from earlier conditions are visible in later ones.

## 4.10 match

`match` evaluates its scrutinee once, then tries each arm in order and evaluates the body of the first arm whose pattern matches and whose guard, if any, is true. Arms are separated by commas; a comma after a block body is optional. All arm bodies must have the same type, or `Never`. Patterns and exhaustiveness are chapter 5.

```vow
let label = match code {
    200 => "ok",
    404 => "not found",
    c if c >= 500 => "server error",
    _ => "other",
}
```

An arm uses `=>` (E0125 for `->` or `:`).

## 4.11 Loops

- `while cond { ... }` repeats while `cond` is true.
- `while let pattern = expr { ... }` repeats while the value matches.
- `for pattern in iterable { ... }` runs once per element (7.9). The pattern must be irrefutable (5.8).
- `loop { ... }` repeats until `break`.

`break` leaves the innermost loop and `continue` starts its next iteration. A loop may be labeled, `outer: for i in 0..n { ... }`, and `break outer` or `continue outer` then refers to it; an unknown label is rejected (E0237). `break` and `continue` outside a loop are rejected (E0312).

`while` and `for` loops have type `()`. A `loop` has the type of the values given to its `break` statements, `break value`; a `loop` with no `break` has type `Never`. `break value` inside `while` or `for` is rejected (E0301), and so is a `loop` where one `break` gives a value and another gives none.

Changing a list while a `for` loop iterates it does not affect the iteration: the loop iterates the value the iterable had when the loop started (3.1).

## 4.12 let else

`let pattern = expr else { block }` binds a refutable pattern (5.8). When the value does not match, the `else` block runs, and it must end in `return`, `break`, `continue`, a panic or another expression of type `Never` (E0323).

```vow
let Some(user) = find(id) else {
    return Err("no user {id}")
}
```

## 4.13 The ? operator

`expr?` unwraps an `Option` or `Result`, returning early from the enclosing function on `None` or `Err`. Its rules are in 10.3.

## 4.14 return

`return expr` leaves the enclosing function with a value; `return` alone returns `()`, and is rejected in a function or closure whose return type is not `()` (E0305). Inside a closure, `return` leaves the closure. `return` has type `Never`.

A function with a non-`()` return type must not reach the end of its body without a value: if the last statement is not an expression of the return type and some path reaches the end, the program is rejected (E0305), at the body's last statement.

## 4.15 Evaluation order

Expressions are evaluated left to right: the callee, then arguments in order; the left operand before the right; the elements of a literal in order; the scrutinee before the arms. In an assignment, the place's index expressions are evaluated before the right-hand side. Side effects, including panics, occur in this order.

`&&`, `||`, `?`, `if`, `match` and `let else` evaluate only what their semantics require.

## 4.16 Interpolation

An interpolated string evaluates its interpolations left to right and joins the literal parts and the printed forms (2.17) of the values. Interpolation of a `Str` inserts it raw.
