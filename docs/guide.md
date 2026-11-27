# Vow guide

Vow is a small, statically typed language built for code written and maintained by agents. It compiles to native code through C. This guide covers the whole language. Read it once before writing Vow; `vow api [module]` lists every standard library function, and `vow explain CODE` describes any diagnostic.

## Commands

```
vow run main.vow          compile and run
vow build main.vow -o app build a binary (--release for optimizations)
vow check main.vow        type check only (--json for machine-readable diagnostics)
vow test main.vow         run the `test` blocks in a file
vow fix main.vow          apply every machine-applicable fix
vow fmt                   format all .vow files under the current directory
vow explain E0506         explain a diagnostic code
vow api json              list a module's public API
vow new name              create a project
```

The compile loop for an agent: `vow check --json`, apply fixes, repeat until clean, then `vow test`.

## A complete program

```vow
struct Item {
    name: Str,
    price: Float,
    qty: Int,
}

fn total(items: [Item]) -> Float {
    var sum = 0.0
    for it in items {
        sum += it.price * it.qty.to_float()
    }
    sum
}

fn main() uses io {
    let items = [
        Item { name: "pen", price: 1.5, qty: 4 },
        Item { name: "pad", price: 3.0, qty: 1 },
    ]
    print("total: {total(items)}")
}
```

Rules visible here:

- `print` writes a value and a newline. Strings print raw (`print("hi")` prints `hi`); other values print in their literal form (`[1, 2]`, `Some("a")`, `Point { x: 1, y: 2 }`).

- `let` is immutable, `var` is mutable. Assigning to a `let` is error E0601 and `vow fix` turns it into `var`.
- The last expression of a block is its value. `return` exists for early exits.
- Strings interpolate with `{expr}`. Write `\{` for a literal brace.
- No implicit conversions: `Int` to `Float` is `.to_float()`, anything to `Str` is `.to_str()`.
- `main` declares the effects it uses (`uses io`).

Reading input: `read_all()` returns all of standard input as a `Str`; `read_lines()` returns it as `[Str]`. Both need `uses io`. `io.read_line()` reads one line at a time (`Str?`, `None` at end of input).

## Types

| Type | Literal | Notes |
| --- | --- | --- |
| `Int` | `42`, `1_000`, `0xff` | 64-bit, overflow panics |
| `Float` | `3.14`, `1e9` | 64-bit |
| `Bool` | `true`, `false` | |
| `Str` | `"hi {name}\n"` | UTF-8, immutable |
| `[T]` | `[1, 2, 3]` | growable list, also written `List[T]` |
| `Map[K, V]` | `{"a": 1}` | keeps insertion order |
| `Set[T]` | `Set[Int].new()`, `xs.to_set()` | keeps insertion order |
| `T?` | `Some(x)`, `None` | short for `Option[T]` |
| `Result[T, E]` | `Ok(x)`, `Err(e)` | |
| `(A, B)` | `(1, "a")` | tuples, fields `.0`, `.1` |
| `fn(A) -> B` | `fn(x) => x + 1` | functions and closures |
| `()` | | unit, what statements return |

Empty collections need an annotation: `let xs: [Int] = []`, `var m: Map[Str, Int] = {}`.

## Values, not references

Every value behaves like a value. Assigning or passing a list gives the receiver its own copy, made lazily: data is shared until one side writes (copy on write). There are no references, pointers, lifetimes, or garbage collector pauses.

```vow
fn main() uses io {
    var a = [1, 2, 3]
    let b = a
    a.push(4)
    print(a)
    print(b)
}
```

This prints `[1, 2, 3, 4]` then `[1, 2, 3]`.

To let a function change a caller's variable, mark the parameter `inout` and the argument `inout` too:

```vow
fn add_bonus(inout scores: [Int], bonus: Int) {
    for i in 0..scores.len() {
        scores[i] += bonus
    }
}

fn main() uses io {
    var s = [10, 20]
    add_bonus(inout s, 5)
    print(s)
}
```

Methods that modify their receiver take `inout self`; calling them needs the receiver to be a `var`.

## Functions

```vow
fn clamp(x: Int, lo: Int, hi: Int) -> Int {
    if x < lo {
        return lo
    }
    if x > hi { hi } else { x }
}

fn apply_twice(f: fn(Int) -> Int, x: Int) -> Int {
    f(f(x))
}

fn main() uses io {
    print(clamp(15, 0, 10))
    let add3 = fn(x) => x + 3
    print(apply_twice(add3, 1))
    print([1, 2, 3].map(fn(x) => x * x))
}
```

Closures capture by value. A closure cannot assign to a captured variable (E0604); return the new value instead.

Arguments can be labeled for readability: `clamp(x, lo: 0, hi: 10)`. Labels are checked against parameter names.

## Structs, enums, and methods

```vow
struct Point {
    x: Int,
    y: Int,
}

impl Point {
    fn origin() -> Point {
        Point { x: 0, y: 0 }
    }

    fn dist2(self, other: Point) -> Int {
        let dx = self.x - other.x
        let dy = self.y - other.y
        dx * dx + dy * dy
    }

    fn shift(inout self, dx: Int) {
        self.x += dx
    }
}

enum Shape {
    Circle(Float),
    Rect(Float, Float),
}

fn area(s: Shape) -> Float {
    match s {
        Circle(r) => 3.14159 * r * r,
        Rect(w, h) => w * h,
    }
}

fn main() uses io {
    var p = Point.origin()
    p.shift(3)
    print(p)
    print(p.dist2(Point { x: 0, y: 4 }))
    print(area(Shape.Rect(2.0, 3.0)))
}
```

Structs and enums get structural equality, ordering, hashing and printing automatically when all their fields support them. Recursive enums (trees, expression ASTs) need no boxing:

```vow
enum Expr {
    Num(Int),
    Add(Expr, Expr),
    Mul(Expr, Expr),
}

fn eval(e: Expr) -> Int {
    match e {
        Num(n) => n,
        Add(a, b) => eval(a) + eval(b),
        Mul(a, b) => eval(a) * eval(b),
    }
}

fn main() uses io {
    print(eval(Expr.Add(Expr.Num(2), Expr.Mul(Expr.Num(3), Expr.Num(4)))))
}
```

Variant names can be used unqualified when they are unambiguous (`Num(n)`); otherwise qualify them (`Expr.Num`).

## Pattern matching

`match` must be exhaustive (E0506 names a missing case). Patterns: literals, `_`, bindings, variants, tuples, struct patterns `Point { x, y: 0 }` (use `..` to skip fields), alternatives `1 | 2`, ranges `0..=9`, and guards `n if n > 0`.

```vow
fn describe(n: Int) -> Str {
    match n {
        0 => "zero",
        1 | 2 | 3 => "small",
        x if x < 0 => "negative",
        _ => "large",
    }
}

fn main() uses io {
    print(describe(2))
    let pair = (1, "one")
    let (num, word) = pair
    print("{num} {word}")
    if let Some(i) = [5, 6, 7].index_of(6) {
        print("found at {i}")
    }
}
```

## Errors: Option and Result

There are no exceptions and no null. Functions that can fail return `Result[T, E]`; values that may be absent are `T?`. The `?` operator returns early with the error (or `None`).

```vow
fn parse_pair(s: Str) -> Result[(Int, Int), Str] {
    let parts = s.split(",")
    if parts.len() != 2 {
        return Err("expected two numbers, got {parts.len()} parts")
    }
    let a = parts[0].trim().parse_int().ok_or("bad first number")?
    let b = parts[1].trim().parse_int().ok_or("bad second number")?
    Ok((a, b))
}

fn main() uses io {
    match parse_pair("3, 4") {
        Ok((a, b)) => print(a + b),
        Err(e) => print("error: {e}"),
    }
    print(parse_pair("x,1"))
    let n = "12".parse_int().or(0)
    print(n)
}
```

Ignoring a returned `Result` is an error (E0306). Discard deliberately with `let _ = f()`.

Useful methods: `or(default)`, `expect(msg)`, `unwrap()`, `map(f)`, `ok_or(err)`, `map_err(f)`, `is_some()`, `is_ok()`, `ok()`.

`panic("msg")`, failed `assert`, out-of-bounds indexing, integer overflow and division by zero stop the program with exit code 101 and print the source location.

## Effects

A function lists the side effects it may perform. Pure functions list nothing.

| Effect | Meaning |
| --- | --- |
| `io` | print, read stdin |
| `fs` | files |
| `net` | network |
| `env` | environment variables and arguments |
| `time` | clocks, sleeping |
| `rand` | random numbers |
| `proc` | run processes, exit |
| `ffi` | foreign C functions |

```vow
import fs

fn save(path: Str, text: Str) -> Result[(), Str] uses fs {
    fs.write(path, text)
}

fn main() uses io, fs {
    match save("/tmp/vow_guide.txt", "hello") {
        Ok(_) => print("saved"),
        Err(e) => print("failed: {e}"),
    }
}
```

Calling an effectful function from one that does not declare the effect is E0404. Effects are checked through every call, so a function's signature tells you everything it can do. Higher-order functions forward their argument's effects with `uses *` on the parameter: `fn each(xs: [Int], f: fn(Int) uses *)`.

A project's `vow.toml` can cap the effects any of its code may use:

```
effects = ["io", "fs"]
```

## Contracts

`requires` and `ensures` state what a function expects and promises. They are checked at runtime (skip with `--unchecked`). In `ensures`, `result` is the return value.

```vow
fn isqrt(n: Int) -> Int
    requires n >= 0
    ensures result * result <= n
{
    var r = 0
    while (r + 1) * (r + 1) <= n {
        r += 1
    }
    r
}

fn main() uses io {
    print(isqrt(17))
}
```

A failed `requires` points at the caller; a failed `ensures` points at the clause.

## Generics and interfaces

```vow
interface Describe {
    fn describe(self) -> Str
}

struct Dog {
    name: Str,
}

impl Describe for Dog {
    fn describe(self) -> Str {
        "dog named {self.name}"
    }
}

fn all_descriptions[T: Describe](xs: [T]) -> [Str] {
    xs.map(fn(x) => x.describe())
}

fn largest[T: Ord](xs: [T]) -> T? {
    var best: T? = None
    for x in xs {
        best = match best {
            None => Some(x),
            Some(b) => if x > b { Some(x) } else { Some(b) },
        }
    }
    best
}

fn main() uses io {
    print(all_descriptions([Dog { name: "Rex" }]))
    print(largest([3, 9, 2]))
}
```

Built-in interfaces: `Eq` (`==`), `Ord` (`<`, sorting), `Hash` (map keys, sets), `Show` (printing). Implement them yourself to override the structural defaults, for example `impl Ord for Task { fn cmp(self, other: Task) -> Int { ... } }`.

## Control flow

```vow
fn main() uses io {
    for i in 0..3 {
        print(i)
    }
    for i in 1..=2 {
        print(i * 10)
    }
    let m = {"a": 1, "b": 2}
    for (k, v) in m {
        print("{k}={v}")
    }
    var n = 0
    while n < 5 {
        n += 2
    }
    loop {
        n -= 1
        if n == 0 {
            break
        }
    }
    let kind = if n == 0 { "zero" } else { "other" }
    print(kind)
}
```

`break` and `continue` work in every loop. Operators: `+ - * / %`, comparisons, `&& || !`. Comparisons work on any ordered type, including strings, lists and tuples (element by element), so `[1, 2] < [1, 3]` and `(2, "a") < (2, "b")` hold. `/` on Int truncates and panics on zero. `+` concatenates strings. There is no `++`.

## Collections

```vow
fn main() uses io {
    var xs = [5, 3, 8, 1]
    xs.push(7)
    xs.sort()
    print(xs)
    print(xs.filter(fn(x) => x > 3).map(fn(x) => x * 2))
    print(xs.fold(0, fn(acc, x) => acc + x))
    print(xs[1..3])
    print(xs.get(10))

    var counts: Map[Str, Int] = {}
    for w in "a b a c a".words() {
        counts[w] = counts.get_or(w, 0) + 1
    }
    print(counts)
    let top = counts.entries().sorted_by_key(fn(e) => (-e.1, e.0))
    print(top[0])
    counts.update("z", 0, fn(n) => n + 1)

    var seen = Set[Str].new()
    seen.add("x")
    print(seen.contains("x"))
}
```

`xs[i]` panics when out of range; `xs.get(i)` returns `T?`. `m[k]` panics on a missing key; `m.get(k)` returns `V?`. Assigning `m[k] = v` inserts. Nested updates work in place: `grid[r][c] = 1`, `m["k"].push(2)`.

List methods: `len push pop insert remove_at clear truncate append reverse reversed slice get first last map filter fold each any all find position count enumerate zip flat_map take skip windows chunks group_by sort sorted sort_by sorted_by sort_by_key sorted_by_key min max min_by_key max_by_key contains index_of dedup to_set sum join is_empty`.

Sorting: `sort()` / `sorted()` use the natural order (tuples and structs compare field by field). For a custom order prefer a key: `people.sorted_by_key(fn(p) => (-p.age, p.name))` sorts by age descending, then name. `sort_by` takes a comparator returning a negative, zero or positive Int; `compare(a, b)` gives one for any ordered type.

Priority queue: `Heap[T]` is a min-heap with `new push pop peek len is_empty from_list to_sorted_list`; push `(-priority, item)` tuples for max-first order.

Map methods: `get get_or contains insert remove update keys values entries len is_empty clear`. Set methods: `add remove contains len union intersection difference is_subset any all filter sorted to_list`.

String methods: `len char_count contains starts_with ends_with find split lines words chars bytes code_at trim trim_start trim_end to_upper to_lower replace repeat slice parse_int parse_float strip_prefix strip_suffix pad_left pad_right is_empty is_digit is_alpha is_alnum is_space is_upper is_lower`. Iterating a string (`for c in s`) or `s.chars()` yields one-character strings, and those compare with `<`: `c >= "a" && c <= "z"`. `s[a..b]` slices by byte offset.

## Modules

Each file is a module. `import util.text` loads `util/text.vow` relative to the entry file; items are used as `text.name`. Only `pub` items are visible outside their module. Standard modules: `io fs env time rand math proc json`.

```vow
import json

fn main() uses io {
    match json.parse("\{\"name\": \"vow\", \"tags\": [1, 2]}") {
        Ok(v) => {
            print(v.get("name"))
            print(json.stringify(v))
        }
        Err(e) => print("bad json: {e}"),
    }
}
```

## Tests

`test` blocks live next to the code. `vow test file.vow` runs each in its own process and reports `ok` / `FAIL` with the failing assertion's values and location.

```
fn double(x: Int) -> Int {
    x * 2
}

test "double" {
    assert_eq(double(4), 8)
    assert(double(-1) < 0, "negatives stay negative")
}
```

## Diagnostics

Every diagnostic has a stable code, a primary location, and often a fix. `vow check --json` prints one JSON object per line:

```
{"code":"E0601","severity":"error","message":"cannot assign to `x` because it is not declared with `var`","span":{...},"fixes":[{"message":"declare it with `var`","applicable":true,"edits":[...]}]}
```

Fixes marked `"applicable": true` are safe to apply mechanically, and `vow fix` applies exactly those. Fixes marked `false` (adding an effect, adding a match arm) are suggestions that change meaning; decide on them yourself.

## Coming from other languages

| You might write | In Vow |
| --- | --- |
| `let mut x` | `var x` |
| `Vec<i32>`, `List<int>` | `[Int]` |
| `HashMap<K, V>` | `Map[K, V]` |
| `null`, `nil` | `None` |
| `x.length`, `len(x)` | `x.len()` |
| `xs.append(v)` | `xs.push(v)` |
| `&mut x` | `inout x` |
| `try`/`catch`, `throw` | `Result` and `?` |
| `'c'` | `"c"` |
| `x as f64` | `x.to_float()` |
| `opt.unwrap_or(d)` | `opt.or(d)` |
| `xs.iter().map(f).collect()` | `xs.map(f)` (no iterators) |
| `format!("{:.2}", x)` | `"{x.fixed(2)}"` |
| `HashSet`, `set()` | `Set[T].new()`, `xs.to_set()` |
| `BinaryHeap`, `heapq` | `Heap[T].new()` (min-heap) |
| `println!`, `console.log` | `print` |
| `a < b < c` | `a < b && b < c` |
