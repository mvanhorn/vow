# 6. Functions and items

## 6.1 Items

The top level of a module holds items: `import` declarations, functions, structs, enums, interfaces, `impl` blocks, type aliases, constants, `extern` blocks (chapter 18) and `test` blocks (chapter 14). Statements are not allowed at the top level; a top-level `let` or `var` is rejected (E0111).

Items may appear in any order and may refer to each other regardless of order. Two items with the same name in one module are rejected (E0202).

## 6.2 Function declarations

```text
fn_decl = attributes? "pub"? "fn" name generics? "(" params? ")" ("->" type)?
          ("uses" effects)? contracts* where_clause? block
```

```vow
fn clamp(x: Int, lo: Int, hi: Int) -> Int
    requires lo <= hi
{
    if x < lo { lo } else if x > hi { hi } else { x }
}
```

A function's signature is its name, generic parameters, parameter names, types and `inout` markers, return type, effects (chapter 8) and contracts (chapter 9). Callers depend only on the signature; a change to a function's body never changes how its callers type-check.

Functions may be recursive and mutually recursive.

## 6.3 Parameters

Each parameter has a name and a type (E0113). Parameter names are unique (E0213). A parameter is an immutable variable inside the body unless it is declared `inout` (3.4). A parameter may be a pattern when the pattern is irrefutable: `fn dist((x, y): (Int, Int)) -> Int`.

Parameter names double as optional call-site labels (4.8). Because labels are checked, renaming a parameter is a change to the function's interface (12.10).

## 6.4 Return values

`-> T` declares the return type; without it the function returns `()`. The body's value is the function's result. `return` leaves early (4.14). A function declared `-> Never` must not return normally.

## 6.5 Methods and impl blocks

```vow
struct Counter {
    count: Int,
}

impl Counter {
    fn new() -> Counter {
        Counter { count: 0 }
    }

    fn get(self) -> Int {
        self.count
    }

    fn bump(inout self, by: Int) {
        self.count += by
    }
}
```

An `impl Type { ... }` block declares functions that belong to a struct, enum or type alias declared in the same package; a block for any other type, such as `impl Int`, is rejected (E0232). A function whose first parameter is `self` or `inout self` is a method, called as `value.method(args)`. Other functions in the block are associated functions, called as `Type.name(args)`. `self` must be the first parameter (E0112) and appears only in `impl` and `interface` blocks (E0214, E0224). `Self` names the implementing type inside an `impl` (E0204 elsewhere).

A type may have several `impl` blocks. Two methods or associated functions with the same name on one type are rejected (E0216). Calling a method without a receiver, `Counter.get()`, is rejected (E0230) with a fix to `value.get()`; calling an associated function on a value is rejected (E0231).

Implementations of interfaces use `impl Interface for Type` (7.4).

## 6.6 Closures

```text
closure = "fn" "(" closure_params? ")" ("->" type)? ("uses" effects)? ("=>" expr | block)
```

`fn(x) => x * 2` and `fn(x: Int) -> Int { x * 2 }` are closures. Parameter types may be omitted when the expected type supplies them (2.15); otherwise they are required (E0308). A closure's effects are inferred from its body unless written.

Closures capture by value (3.6). A closure is a value of function type (2.11) and can be stored, returned and passed like any other value. Named functions are values too: `xs.map(double)`.

## 6.7 Constants

`const MAX_RETRIES: Int = 5` declares a constant. The type annotation is required. The initializer is evaluated once, at compile time. It may use literals, operators, other constants, constructors of structs, enums, tuples, lists, maps and sets, and calls to functions that have no effects (E0405). A constant whose evaluation panics is rejected (E0326) with the panic message, and cyclic constants are rejected (E0805).

Constants are written in upper snake case (E0201 for other spellings).

## 6.8 Attributes

An attribute starts with `@` and precedes the item or parameter it applies to. Vow 1.0 defines:

| Attribute | Applies to | Meaning |
| --- | --- | --- |
| `@discardable` | functions | discarding the result is allowed (4.1) |
| `@deprecated("message")` | items | uses of the item produce warning W0006 with the message |
| `@link("name")` | `extern` blocks | the native library to link (18.8) |
| `@c_name("symbol")` | extern functions | the C symbol when it differs from the Vow name (18.2) |
| `@sendable` | extern handles | the handle may move between tasks (18.6) |

An unknown attribute, or an attribute in the wrong place, is rejected (E0238).

## 6.9 The main function

A program's entry module (11.2) must declare `fn main()`. It takes no parameters (E0221); command-line arguments come from `env.args()` (15.12). It declares the effects it uses like any function.

`main` returns `()` or `Result[(), E]` where `E` implements `Show`. When `main` returns `Err(e)`, the program prints `error: ` followed by the printed form of `e` (with a `Str` printed raw) and a newline to standard error, and exits with code 1. When `main` returns normally, the program exits with code 0 after flushing standard output and standard error. Any other return type is rejected (E0324).

## 6.10 The prelude

Every module sees the prelude without importing it:

- Types: `Int`, `Int8`, `Int16`, `Int32`, `Int64`, `UInt8`, `Byte`, `UInt16`, `UInt32`, `UInt64`, `Float`, `Float32`, `Float64`, `Bool`, `Str`, `StrBuilder`, `List`, `Map`, `Set`, `Option`, `Result`, `Range`, `Never`.
- Variants: `Some`, `None`, `Ok`, `Err`.
- Interfaces: those of 7.7.
- Functions: `print(value) uses io`, `eprint(value) uses io` (to standard error), `read_all() -> Str uses io`, `read_lines() -> [Str] uses io`, `panic(message: Str) -> Never`, `todo() -> Never`, `unreachable() -> Never`, `assert(cond: Bool)`, `assert(cond: Bool, message: Str)`, `assert_eq(left, right)`, `assert_ne(left, right)`, `compare(a, b) -> Int` (returns -1, 0 or 1 by the `Ord` order), `min(a, b)`, `max(a, b)`.

`print` and `eprint` write the printed form of their argument (2.17), with a `Str` written raw, followed by a newline. A name declared in a module shadows the prelude name of the same name within that module.
