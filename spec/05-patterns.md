# 5. Patterns

## 5.1 Pattern forms

Patterns appear in `match` arms, `if let`, `while let`, `let`, `var`, `let else`, `for` loops and closure and function parameters.

```text
pattern = alternative ("|" alternative)*
alternative =
    "_"                                   wildcard
  | ident                                 binding
  | ident "@" alternative                 binding with a subpattern
  | literal | "-" literal                 literal
  | literal ("..=" | "..") literal        range
  | "(" pattern ("," pattern)+ ","? ")"   tuple
  | path "(" pattern ("," pattern)* ")"   variant with fields
  | path                                  unit variant or constant
  | Name "{" field_pats ("," "..")? "}"   struct
  | "[" list_pats "]"                     list
```

A pattern is checked against the type of the value it matches. A pattern whose form cannot match that type, such as an integer literal against a `Str`, is rejected (E0502).

## 5.2 Literal and range patterns

Integer, float, string, `Bool` and `()` literals match equal values. Float literal patterns compare with the total order (2.3), so `NaN` patterns are not allowed (E0502).

`a..=b` matches values from `a` to `b` inclusive and `a..b` excludes `b`; both bounds are literals of the same integer type, or single-scalar string literals, which compare as strings. An empty range pattern is rejected (E0502).

A constant (6.7) used as a pattern matches values equal to it. An identifier that starts with a lowercase letter is always a binding, never a constant.

## 5.3 Bindings and wildcards

An identifier binds the matched value to a new immutable variable; `var name` binds a mutable one. `_` matches anything and binds nothing. `name @ subpattern` binds the whole value when the subpattern matches: `n @ 1..=9`.

A name may appear only once in a pattern, except in different alternatives (5.6).

## 5.4 Tuple, struct and variant patterns

`(a, b)` matches a tuple with the same number of elements (E0504). `Some(x)`, `Shape.Rect(w, h)` and the unqualified forms match an enum variant and its positional fields; the field count must match (E0504). A unit variant is matched by its name.

`Point { x, y: 0 }` matches a struct: `x` binds field `x`, and `y: 0` matches field `y` against `0`. Every field must be named unless the pattern ends with `..` (E0505).

## 5.5 List patterns

`[]` matches an empty list. `[a, b]` matches a list of exactly two elements. `..` matches any number of elements and may appear once (E0507): `[first, ..]`, `[.., last]`, `[first, .., last]`. `..rest` binds the matched middle as a new list: `[head, ..tail]`.

## 5.6 Alternatives

`p | q` matches when either alternative matches. Every alternative must bind the same names with the same types (E0503). Alternatives are tried left to right.

## 5.7 Guards

A `match` arm may carry a guard, `pattern if condition`. The guard is evaluated only when the pattern matches, with the pattern's bindings in scope; when it is false, matching continues with the next arm. An arm with a guard does not count toward exhaustiveness.

## 5.8 Refutability

A pattern is irrefutable when it matches every value of its type: bindings, `_`, tuples of irrefutable patterns, structs whose field patterns are irrefutable, and single-variant enum patterns with irrefutable fields.

`let`, `var`, function parameters, closure parameters and `for` loops require irrefutable patterns (E0501). The diagnostic offers `let ... else` (4.12) or `if let` as a suggestion-only fix.

## 5.9 Exhaustiveness and reachability

A `match` must be exhaustive: for every value of the scrutinee's type, some arm without a guard matches it. A non-exhaustive `match` is rejected (E0506), and the diagnostic names at least one value that no arm matches, written as a pattern (`Blue`, `Some(Err(_))`, `[_, _, ..]`). Its suggestion-only fix adds arms for the missing cases.

Exhaustiveness is decided by the usefulness algorithm over the scrutinee's type: enums by their variants, `Bool` by `true` and `false`, tuples and structs by their fields, lists by their length, and integer types by their exact range, so `0..=127` and `-128..=-1` exhaust `Int8`. Strings and floats are exhausted only by a binding or `_`.

An arm that can never be reached, because earlier unguarded arms match every value it matches, is reported as a warning (W0004).
