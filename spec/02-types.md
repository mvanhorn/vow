# 2. Types

## 2.1 Overview

Every expression has a type known at compile time. Vow has no implicit conversions between types, no null, no subtyping between named types, and no references: every type describes a value (chapter 3).

| Group | Types |
| --- | --- |
| Integers | `Int`, `Int8`, `Int16`, `Int32`, `Int64`, `UInt8` (`Byte`), `UInt16`, `UInt32`, `UInt64` |
| Floating point | `Float` (`Float64`), `Float32` |
| Other scalars | `Bool`, `()` |
| Text | `Str` |
| Built-in compound | tuples, `[T]`, `Map[K, V]`, `Set[T]`, `T?`, `Result[T, E]`, function types |
| Declared | structs, enums, type aliases, handles (3.7) |
| Abstract | type parameters (7.1), `any I` (7.10), `Never` |

## 2.2 Integer types

| Type | Range |
| --- | --- |
| `Int`, `Int64` | -2^63 to 2^63-1 |
| `Int32` | -2^31 to 2^31-1 |
| `Int16` | -2^15 to 2^15-1 |
| `Int8` | -128 to 127 |
| `UInt64` | 0 to 2^64-1 |
| `UInt32` | 0 to 2^32-1 |
| `UInt16` | 0 to 65535 |
| `UInt8`, `Byte` | 0 to 255 |

`Int` and `Int64` are the same type, as are `Byte` and `UInt8`. `Int` is the type of integer literals and of lengths, indexes and counts throughout the standard library.

Arithmetic that overflows its type panics (4.4) in every build mode. Conversions between integer types are explicit method calls: `x.to_int32()` panics when the value does not fit, `x.try_to_int32()` returns `Int32?`, and `x.wrap_to_int32()` keeps the low bits. Each integer type has the same three methods for every other integer type, plus `to_float()` and `to_float32()`.

## 2.3 Floating-point types

`Float` (`Float64`) and `Float32` are IEEE 754 binary64 and binary32. Arithmetic follows IEEE 754 with round-to-nearest-even; it does not panic, and division by zero gives an infinity or NaN.

`x.to_int()` converts toward zero and panics when the value is NaN or outside `Int`'s range; `x.try_to_int()` returns `Int?`. `round()` (halfway cases away from zero), `floor()`, `ceil()` and `trunc()` return `Float`.

The operators `==`, `<` and the other comparisons follow IEEE 754: NaN is unequal to everything, including itself. The `Ord` and `Eq` implementations of the float types (7.7) use the IEEE 754 total order instead, so sorting and map keys behave predictably; `compare(a, b)` uses the total order too.

## 2.4 Bool

`Bool` has the values `true` and `false`. Conditions of `if`, `while`, `&&`, `||`, `!` and contracts must have type `Bool`; integers are not truthy (E0301).

## 2.5 Str

`Str` is an immutable sequence of UTF-8 encoded Unicode scalar values. `len()` is the length in bytes; `char_count()` is the number of scalar values. Indexing a string with a range slices by byte offsets and panics when an offset is not on a scalar value boundary (4.7). Iterating a string yields each scalar value as a one-scalar `Str`, so `for c in s` gives strings that compare with `<` and `==`. There is no character type.

Strings compare by their bytes, which is the same as comparing by scalar values.

## 2.6 Unit and Never

`()` is the unit type and its only value, also written `()`. A block whose last statement is not an expression, a function with no declared return type, and every loop other than `loop` with `break value` have type `()`.

`Never` is the type of expressions that do not produce a value: `return`, `break`, `continue`, `panic(...)`, and calls to functions declared `-> Never`. `Never` converts to every type, so `let x: Int = if ok { 1 } else { panic("no") }` is well typed. `Never` may be written as a return type and nowhere else (E0206).

## 2.7 Tuples

`(A, B)`, `(A, B, C)` and so on are tuple types with two or more elements; `(A,)` is not a tuple and `(A)` is just `A`. Tuple values are written `(1, "a")`. Fields are read as `.0`, `.1` and so on. Tuples compare element by element, left to right.

## 2.8 Lists

`[T]` is a growable list of `T`, also written `List[T]`. List values are written `[1, 2, 3]`. An empty list literal needs an expected type: `let xs: [Int] = []` (E0308 otherwise). Lists keep their elements in order, compare element by element (shorter prefix first), and index from zero.

## 2.9 Maps and sets

`Map[K, V]` maps keys to values and `Set[T]` holds distinct values. Keys and set elements must implement `Eq` and `Hash` (7.7). Both keep insertion order: iteration, printing and `keys()` return entries in the order they were first inserted, and removing then reinserting a key moves it to the end. The order is part of the language, so programs print the same output on every run and every platform.

Map literals are written `{"a": 1, "b": 2}`. `{}` is an empty map or an empty set, chosen by the expected type; without one it is an error (E0308). A set literal has no syntax of its own: use `Set[Int].new()`, `Set.of([1, 2])` or `[1, 2].to_set()`.

Writing `Map<K, V>` or `{K: V}` as a type is rejected (E0116) with the fix `Map[K, V]`.

## 2.10 Option and Result

`T?` is shorthand for `Option[T]`, declared `enum Option[T] { None, Some(T) }`, so `None` orders before every `Some` (7.8). `Result[T, E]` is declared `enum Result[T, E] { Ok(T), Err(E) }`. Both are ordinary enums declared in the prelude (6.10) and have the methods listed in 15.2. Chapter 10 covers their role in error handling.

`T??` is `Option[Option[T]]` and is allowed.

## 2.11 Function types

`fn(A, B) -> R uses E` is the type of functions and closures that take an `A` and a `B`, return `R`, and may perform the effects `E` (chapter 8). `-> R` is omitted when `R` is `()`; `uses E` is omitted when there are no effects. Parameter labels and `inout` markers are part of a function type: `fn(inout [Int], Int)`.

Two function types are the same type when their parameters, return type and effect sets are the same. A function value whose effects are a subset of the expected type's effects converts to the expected type. A function value with an effect the expected type does not allow, or with a different `inout` marker, has the wrong type (E0301).

## 2.12 Structs

```vow
struct Point {
    x: Int,
    y: Int,
}

pub struct User {
    pub name: Str,
    age: Int,
}
```

A struct is a named record. Field names are unique within a struct (E0210). A struct with no fields is written `struct Marker {}` and its value is `Marker {}`. Fields are private to the struct's module unless marked `pub` (11.4); reading or writing a private field elsewhere is rejected (E0203).

A struct may contain itself through a list, map, set, option or enum, and through other structs; the compiler chooses the representation. A struct that contains itself directly, with no such indirection, can have no finite value and is rejected (E0212).

## 2.13 Enums

```vow
enum Shape {
    Circle(Float),
    Rect(Float, Float),
    Empty,
}
```

An enum is a tagged union of variants. A variant carries zero or more positional fields. Named-field variants are not part of Vow; `Rect { w: Float }` inside an enum is rejected (E0115) with a fix that converts it to positional fields. An enum needs at least one variant (E0211).

A variant is written qualified, `Shape.Circle(1.0)`, or unqualified, `Circle(1.0)`, when exactly one enum in scope has a variant of that name; otherwise the unqualified form is rejected (E0222). Unit variants are values: `Shape.Empty`.

Enums may be recursive without any annotation:

```vow
enum Expr {
    Num(Int),
    Add(Expr, Expr),
}
```

## 2.14 Type aliases

`type Grid = [[Int]]` declares an alias. `type Pair[T] = (T, T)` declares a generic alias. An alias is the same type as what it names, not a new type. An alias may not refer to itself (E0212).

## 2.15 Type inference and annotations

Item signatures are explicit: every function parameter, function return type other than `()`, struct field, constant and type alias has a written type (E0113, E0114). Inside function bodies types are inferred from local information: a `let` or `var` without an annotation takes the type of its initializer, and the arguments of a call are checked against the parameter types.

The expected type of an expression is the type its context requires: an annotation, a parameter type, a field type, a return type, or the element type of an enclosing literal. Integer literals, float literals, empty collection literals, `None`, `Ok`, `Err` and closures with unannotated parameters use the expected type. When an expression's type cannot be determined from itself and its expected type, the program is rejected (E0308) with a fix that adds an annotation when one can be named.

Inference never crosses function boundaries: changing a function's body never changes the types its callers see.

## 2.16 Type equivalence

Structs, enums and handles are nominal: two declarations with the same fields are different types. Tuples, lists, maps, sets, options, results and function types are structural. Type aliases are transparent.

Type names are written with an uppercase initial (E0201). Generic arguments use square brackets: `Map[Str, Int]`; angle brackets are rejected (E0117). A type parameter cannot itself take type arguments (E0205).

## 2.17 Printed form

Every type has a printed form, used by `print`, by interpolation of non-string values, by `to_str()`, by `assert_eq` failures and by `vow test` output. The printed form is the type's `Show` implementation (7.7); the structural implementation is:

| Value | Printed form |
| --- | --- |
| integers | decimal, with a leading `-` when negative: `-12` |
| floats | the shortest decimal that reads back to the same value, always with a `.` or an exponent: `1.0`, `0.1`, `1e+21`, `inf`, `-inf`, `NaN` |
| `Bool` | `true`, `false` |
| `Str` at top level of `print` or interpolation | the raw text |
| `Str` inside another value | quoted with the escapes of 1.8.1: `"a\"b"` |
| `()` | `()` |
| tuples | `(1, "a")` |
| lists | `[1, 2, 3]` |
| maps | `{"a": 1, "b": 2}`; empty map `{}` |
| sets | `Set{1, 2}`; empty set `Set{}` |
| structs | `Point { x: 1, y: 2 }`; no fields `Marker {}` |
| enum variants | unqualified: `Circle(1.0)`, `Empty`, `Some("a")`, `None`, `Ok(1)`, `Err("bad")` |
| functions and closures | `<fn>` |
| handles | `<TypeName>` |

Floats print with up to 17 significant digits in plain notation when the decimal exponent is between -7 and 20, and in exponent notation (`1e+21`, `1.5e-8`) otherwise.
