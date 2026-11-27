# 7. Generics and interfaces

## 7.1 Type parameters

Functions, structs, enums, interfaces, type aliases and `impl` blocks may take type parameters in square brackets:

```vow
struct Pair[A, B] {
    first: A,
    second: B,
}

fn swap[A, B](p: Pair[A, B]) -> Pair[B, A] {
    Pair { first: p.second, second: p.first }
}
```

Type parameters are written with an uppercase initial (E0201). A generic item used with the wrong number of type arguments is rejected (E0228). Type arguments of a call are inferred from the arguments and the expected type, or given explicitly: `parse[Int]("4")`.

## 7.2 Bounds and where clauses

A bound requires a type parameter to implement interfaces: `fn largest[T: Ord](xs: [T]) -> T?`. Several bounds are joined with `+`: `T: Eq + Hash`. A `where` clause states the same thing after the signature, and also constrains associated types:

```vow
fn total[I](items: I) -> Int
    where I: Iterable, I.Item == Int
{
    var sum = 0
    for x in items {
        sum += x
    }
    sum
}
```

Inside a generic body, a value of a type parameter supports only the operations its bounds provide. A call that uses a type not implementing a required interface is rejected (E0307), and the diagnostic names the missing interface and, when the type implements a similar interface, the missing method. A bound may also be a function type: `F: fn(Int) -> Int` requires `F` to be a function or closure type with that signature and any effects (8.5). A bound that names something other than an interface or a function type is rejected (E0209).

## 7.3 Interfaces

An interface names a set of methods, associated functions and associated types that a type can provide:

```vow
interface Shape {
    fn area(self) -> Float
    fn name(self) -> Str {
        "shape"
    }
}
```

A method with a body is a default method (7.5). Interface methods may declare effects (8.6) and contracts (9.5). An interface may require other interfaces: `interface Ordered: Eq { ... }` means every implementing type must also implement `Eq`.

An interface is not a type. Using an interface name where a type is expected is rejected (E0207) with a fix to use a type parameter with a bound or `any Interface` (7.10).

## 7.4 Implementations and coherence

`impl Interface for Type { ... }` declares that `Type` implements `Interface`. It must define every required method without a default (E0217) with signatures that match the interface after substituting `Self` (E0218), and may not define methods the interface does not declare (E0219).

Implementations may be generic: `impl[T: Show] Show for Pair[T, T] { ... }`.

Coherence rules keep implementations unique and predictable:

- An implementation is allowed only in the package that declares the interface or the package that declares the type (the orphan rule). Others are rejected (E0232).
- Two implementations of the same interface whose types can overlap for some type arguments are rejected (E0232). There is no specialization.

## 7.5 Default methods

A default method's body is used by every implementation that does not define the method. An implementation may override a default by defining the method with the same signature. Default bodies may call other methods of the interface through `self`.

## 7.6 Associated types

An interface may declare associated types, which each implementation fixes:

```vow
interface Container {
    type Item
    fn items(self) -> [Self.Item]
}

impl Container for Inventory {
    type Item = Str
    fn items(self) -> [Str] {
        self.names
    }
}
```

An implementation must define every associated type (E0234). Associated types are written `Self.Item` inside the interface and `T.Item` through a bound; an unknown associated type is rejected (E0235). Where clauses may require an associated type to equal a type (`I.Item == Int`) or to satisfy bounds (`I.Item: Show`). At a call site the associated type resolves to the implementation's concrete type.

## 7.7 Built-in interfaces

| Interface | Provides | Used by |
| --- | --- | --- |
| `Eq` | `fn eq(self, other: Self) -> Bool` | `==`, `!=`, `contains`, map keys |
| `Ord: Eq` | `fn cmp(self, other: Self) -> Int` (negative, zero or positive) | `<` and friends, `sort`, `min`, `max`, `compare` |
| `Hash: Eq` | `fn hash(self, inout h: Hasher)` | map keys, set elements |
| `Show` | `fn show(self) -> Str` (default: the text `write_to` produces), and `fn write_to(self, inout out: StrBuilder)` (default: `out.push_str(self.show())`) | printing, interpolation, `to_str()` |
| `Default` | `fn default() -> Self` | `Map.get_or_default`, struct update helpers |
| `From[T]` | `fn from(value: T) -> Self` | `?` error conversion (10.3), `T.into()` |
| `Add`, `Sub`, `Mul`, `Div`, `Rem` | `fn add(self, other: Self) -> Self` and so on | `+ - * / %` |
| `Neg` | `fn neg(self) -> Self` | prefix `-` |
| `Index[K]` | `type Output`, `fn index(self, key: K) -> Self.Output` | `v[k]` |
| `Iterator` | 7.9 | adapters, `for` |
| `Iterable` | 7.9 | `for` |
| `FromIterator[T]` | `fn from_iter[I](items: I) -> Self where I: Iterator, I.Item == T` | `collect` |
| `Send` | no methods; implemented by sendable types (3.8) | tasks and channels |
| `Error: Show` | `fn message(self) -> Str` (default: the printed form) | error values (10.1) |
| `Arbitrary` | `fn arbitrary(inout g: Gen) -> Self`, `fn shrink(self) -> [Self]` | property tests (14.4) |

`Send` cannot be implemented by hand (E0232); the compiler derives it.

An implementation of `Show` defines `show`, `write_to`, or both, and defining neither is rejected (E0217). When both are defined they must produce the same text; the printed form (2.17) used by `print`, interpolation, `to_str()`, `assert_eq` and `vow test` is that text. Printing and interpolation call `write_to`, so an implementation that defines only `write_to` and builds its text with `out.push(field)` and `out.push_str(text)` prints without allocating an intermediate string, provided every field it pushes prints the same way (3.11). The built-in and derived implementations define both.

`write_to` writes a value's printed form as it appears inside another value, so a `Str` field written with `out.push(field)` is quoted (2.17). The raw form of a top-level `Str` in `print` and interpolation is applied by those callers, not by `write_to`.

## 7.8 Structural derivation

`Eq`, `Ord`, `Hash` and `Show` are implemented automatically for every struct, enum and tuple whose parts all implement them, with structural behavior: fields compared in declaration order, variants ordered by declaration order and then by fields, printing as in 2.17. Lists, maps, sets, options and results implement them when their element types do. A map's equality ignores insertion order; its ordering is not defined (`Map` does not implement `Ord`).

An explicit `impl` replaces the structural implementation for that type. A type whose parts do not support an interface does not implement it, and using it where the interface is required is rejected (E0307) naming the field that lacks it.

Function types implement none of these interfaces except `Show` (printing `<fn>`). Handles implement only `Show`.

## 7.9 Iterators

```vow
interface Iterator {
    type Item
    fn next(inout self) -> Self.Item? uses *
}

interface Iterable {
    type Item
    type Iter: Iterator where Self.Iter.Item == Self.Item
    fn iter(self) -> Self.Iter
}
```

`for x in v` evaluates `v.iter()` once (or uses `v` directly when it is an `Iterator`) and calls `next` until it returns `None`. Lists, maps (yielding `(K, V)` tuples), sets, strings (yielding one-scalar `Str`), ranges, channel receivers (13.4) and every `Iterator` are iterable.

`Iterator` has default methods that return lazy adapters: `map`, `filter`, `filter_map`, `flat_map`, `enumerate`, `zip`, `chain`, `take`, `skip`, `take_while`, `skip_while`, `step`, `peekable`, `windows` and `chunks` on lists; and consuming methods: `collect`, `fold`, `sum`, `count`, `min`, `max`, `min_by_key`, `max_by_key`, `any`, `all`, `find`, `position`, `last`, `each`, `join` (for `Str` items). An adapter does no work until it is consumed. `collect[C]()` builds any `FromIterator` collection, chosen by the expected type or an explicit argument: `let s: Set[Int] = xs.iter().map(f).collect()`.

The adapters are generic structs; with monomorphization (7.11) a chain such as `xs.iter().filter(p).map(f).sum()` allocates nothing and compiles to a loop.

Lists keep eager convenience methods with the same names (`xs.map(f)` returns a list, 15.2), because short eager chains are what agents write most often. The two forms do not conflict: list methods are found before interface default methods (4.8).

## 7.10 Existential types

`any I` is a type holding a value of some type that implements interface `I`, chosen at run time. A value converts to `any I` when its type implements `I`: `let shapes: [any Shape] = [circle, square]`. Calls through `any I` dispatch to the value's implementation.

An interface is usable as `any I` only when every method takes `self` or `inout self`, does not mention `Self` elsewhere in its signature, has no type parameters, and does not declare `uses *`; associated types must be fixed: `any Iterator[Item = Int]`. Using another interface this way is rejected (E0233) naming the method that prevents it.

`any I` implements `I`, `Show`, and `Send` when the interface requires `Send` (`interface Job: Send`).

## 7.11 Monomorphization

Generic functions and types are compiled separately for each set of type arguments they are used with. Generic code therefore has the same run-time cost as code written for the concrete types: no boxing, no dynamic dispatch, and no allocation that the concrete code would not do. Only `any I` (7.10) dispatches dynamically.
