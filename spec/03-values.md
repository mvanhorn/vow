# 3. Values and ownership

## 3.1 Value semantics

Every Vow value behaves as an independent value. Assigning a value to a variable, passing it to a function, storing it in a collection, capturing it in a closure and sending it to another task all give the receiver its own value. A later change through one name is never visible through another.

```vow
fn main() uses io {
    var a = [1, 2, 3]
    let b = a
    a.push(4)
    print(a)
    print(b)
}
// prints:
// [1, 2, 3, 4]
// [1, 2, 3]
```

There are no references, pointers, lifetimes, borrow annotations or garbage-collector pauses. The only exception to value semantics is handles (3.7), which stand for resources outside the program.

The compiler is free to share storage between values and to copy lazily (3.10), as long as no program can observe sharing except through timing and memory use. Value semantics never force a copy or an allocation beyond those listed in 3.11.

## 3.2 Variables

`let name = expr` declares an immutable variable and `var name = expr` a mutable one. Either may carry a type annotation: `var total: Float = 0`. A `let` or `var` may also bind a pattern (5.8): `let (a, b) = pair`.

A variable is in scope from the statement after its declaration to the end of the enclosing block. A later declaration with the same name in the same or an inner block shadows the earlier one; shadowing is allowed and is not a warning.

A `var` may be declared without an initializer only when it has a type annotation and every path assigns it before any read: `var label: Str` followed by an `if` that assigns both branches. A read that some path reaches before an assignment is rejected (E0311).

There are no global variables. Top-level `let` and `var` are rejected (E0111); use a constant (6.7) or pass the value as a parameter.

## 3.3 Assignment and places

A place is a variable, a field of a place (`p.x`), an element of a list place (`xs[i]`), or a value in a map place (`m[k]`). Assignment `place = expr` and compound assignment `place += expr` and so on require the root variable of the place to be a `var` (E0601, with a safe fix that changes the declaration to `var`). Any other assignment target, such as a call result or a literal, is rejected (E0602).

Assigning to a list element whose index is out of range panics (4.7). Assigning to `m[k]` inserts the key when it is missing. Assigning to a deeper place, `m[k].x = 1` or `m[k][0] = 1`, requires the key to exist and panics when it does not.

Nested places update in place: `grid[r][c] = 1` changes one element of one row of `grid` and nothing else.

Assignment is a statement, not an expression; `if x = 1` is rejected (E0110).

## 3.4 inout parameters

A parameter declared `inout` lets the callee change a variable of the caller:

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
// prints: [15, 25]
```

The argument for an `inout` parameter must be written `inout place` at the call site (E0603, with a safe fix) and the place must be rooted in a `var` (E0606). Writing `inout` before an argument whose parameter is not `inout` is rejected (E0603).

The semantics are copy-in, copy-out: the callee works on the value, and when the call returns, normally or through `?`, the final value is written back to the place. The compiler may pass the place directly when no program can tell the difference, which the exclusivity rule (3.5) guarantees.

A method declared with `inout self` (6.5) changes its receiver. Calling it requires the receiver to be a place rooted in a `var` (E0607): `xs.push(1)` on a `let xs` is rejected with a safe fix that changes the declaration to `var`.

## 3.5 Exclusivity

During a call, a place passed `inout` may not be accessed through any other argument of the same call. Two places overlap when one is the other or is a part of the other: `x` and `x.a`, `xs` and `xs[0]`, and `xs[i]` and `xs[j]` unless `i` and `j` are distinct integer literals. A call that passes overlapping places when at least one is `inout` is rejected (E0605):

```vow
swap(inout x, inout x)          // E0605
update(inout p, p.x)            // E0605
swap(inout xs[0], inout xs[1])  // allowed: distinct literal indexes
```

Note: because values have no identity, exclusivity is the only aliasing rule in Vow, and it is checked entirely at compile time.

## 3.6 Closures and capture

A closure (6.6) captures the variables it uses by value at the moment it is created. Later changes to a captured `var` in the enclosing function are not seen by the closure, and the closure cannot assign to a captured variable (E0604); return the new value instead, or pass the variable `inout`. An `inout` parameter may be captured; the closure receives a copy of its value at creation.

## 3.7 Handles

A handle is a value that stands for a resource outside the program's memory: an open file, a socket, a channel endpoint, a process, a resource owned by C code. Handles are declared by the standard library and by C bindings (18.6); programs cannot declare handle types directly.

Copying a handle copies the reference to the resource, not the resource: all copies refer to the same open file. A handle's resource is released exactly once, after the last copy is gone (3.9). Handles may provide an explicit `close()`; operations on a closed handle return an error value, never undefined behavior.

Handles have no structural equality or ordering. They print as `<TypeName>` (2.17).

## 3.8 Sendable values

A value is sendable when it may move to another task (chapter 13). Every value is sendable except:

- a handle whose type is not declared sendable (C handles default to not sendable, 18.6; standard library handles are sendable),
- a closure that captures a value that is not sendable,
- a struct, enum, tuple or collection that contains a value that is not sendable.

The built-in interface `Send` (7.7) is implemented exactly by the sendable types. The compiler checks it wherever a value crosses tasks (13.8).

## 3.9 Lifetime and release

A value lives as long as some variable, collection, closure or task can still reach it. Values cannot form cycles, because there are no references; release therefore never needs a collector.

When a handle's last copy becomes unreachable, its release function runs exactly once. It runs no earlier than the last use of the handle and no later than the end of the block in which the last copy's owner goes out of scope, or the end of the expression statement that produced a temporary copy. Programs that need a resource released at a precise point call its `close()`.

When the program exits normally, every remaining handle is released. When it exits by a panic (10.5) or by `proc.exit` (15.11), handles are not released; the operating system reclaims them.

## 3.10 Implementation model (non-normative)

The reference implementation stores the contents of strings, lists, maps, sets and other collections, the captures of escaping closures, and the recursive fields of recursive enums in reference-counted heap cells, following Perceus and Lean 4. Everything else is stored inline (3.11). The compiler inserts reference count operations, infers when a parameter can be borrowed without counting, and reuses a cell in place when its count is one. A write to a shared cell copies it first (copy on write), so `a.push(4)` above copies `a`'s storage once and later pushes do not copy again.

Reference counts are non-atomic while a value is reachable from one task. When a value is sent to another task without being copied, its cells are marked shared and use atomic counts from then on.

These choices are invisible to programs except through time and memory use. A conforming implementation may use any strategy that preserves the semantics of this chapter.

## 3.11 Cost guarantees

Value semantics describe what a program means, not what it costs. A conforming implementation meets these bounds in release builds, so that idiomatic Vow pays nothing for value semantics that equivalent Rust code would not pay:

- Integers, floats, `Bool`, `()`, and structs, tuples and enums built only from them are stored inline, in registers, on the stack or inside their container. Creating, copying, passing or returning them never allocates.
- Assigning a value, passing it as an ordinary argument, returning it, storing it in a collection and capturing it in a closure never copy a string's or collection's contents, so their cost does not grow with its length. Inline aggregates are copied byte for byte, as in Rust. Contents are copied only by the first write to storage that another live value still shares (3.10).
- An `inout` argument (3.4) and an `inout self` receiver are passed by address. Copy-in, copy-out never copies the value.
- Writing through a place whose storage is not shared, such as `xs.push(x)`, `s += t`, `xs[i] = v` or `m[k] = v` on a value no other live value shares, updates the storage in place. Appends take amortized constant time.
- Slicing a list or string (4.7) does not copy its elements. The slice shares the original's storage until one of them is written.
- Iterator chains over built-in collections (7.9) and calls of generic functions (7.11) allocate and dispatch no more than the same loop written by hand for the concrete types: `collect` allocates only its result, and only a call through `any I` (7.10) dispatches at run time.
- A closure passed as an argument that does not outlive the call does not allocate its captures, and a call of a closure whose body is known at compile time is a direct call.
- A value sent to another task (13.8) or returned through `join` is moved, without copying, when the sender does not use it again.
- Printing and interpolation (1.8.2, 2.17) write each value's printed form straight into the output or result string, with no intermediate string per value for built-in types, derived `Show` implementations, and implementations that define `write_to` (7.7); containers and derived implementations write their elements and fields through the elements' own `write_to`.
- Effect operations in a program that installs only default handlers are direct calls (8.9).

Run-time checks the specification requires (integer overflow 4.4, bounds 4.7, contracts 9) remain, but a check the compiler proves can never fail may be removed, since removing it is unobservable.

Note: these bounds are what the release-runtime benchmarks hold Vow to against Rust and Go. A program the guarantees cover that is slower than its Rust equivalent is a compiler bug, not a language cost.


## 3.12 Reference-count cell layout

This section fixes the binary layout and runtime interface of the reference implementation's heap cells (3.10), so that generated code and the runtime platform layer can be built separately. Programs cannot observe it, and another conforming implementation may choose differently. All supported targets are 64-bit.

A cell is a 16-byte header followed by its payload. A pointer to a cell points at the header; the payload starts 16 bytes after it and is 16-byte aligned.

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 0 | 4 | `rc` | signed 32-bit reference count, described below |
| 4 | 4 | `size` | payload size in bytes, used to free the cell |
| 8 | 8 | `type` | pointer to the cell's type descriptor |

The sign of `rc` carries the shared flag, so no separate flag word exists:

- `rc > 0`: the cell is local. Only the task that owns it can reach it, and counts change with ordinary loads and stores. The count is `rc`.
- `rc < 0`: the cell is shared (3.10, 13.8). Counts change with atomic operations, and the count is `-rc`.
- `rc == 0`: the cell is immortal. Counting operations do nothing, it is never freed, and it is never unique. Cells in static data, such as string literals, are immortal.

A cell becomes shared only by `vow_rt_mark_shared` and never becomes local again.

Overflow: when an increment would take the count past 2,147,483,647, the cell becomes immortal (`rc = 0`) instead. It is then never freed, so the result is a leak, never a use after free.

Memory ordering for shared cells: an increment is a relaxed atomic add, and a decrement is a release atomic subtract. The decrement that reaches zero is followed by an acquire fence before the cell is dropped. The uniqueness test is an acquire load.

The type descriptor gives the runtime what it needs to release or share a cell without knowing its Vow type:

```c
typedef struct VowCell VowCell;

typedef struct VowCellType {
    /* Calls visit once for each cell pointer held in the payload. */
    void (*children)(void *payload, void (*visit)(VowCell *child));
    /* Releases resources the payload owns that are not cells, such as a
       handle's release function (3.9); NULL when there are none. */
    void (*finalize)(void *payload);
} VowCellType;
```

The runtime platform layer exports these functions with the C calling convention of each target:

```c
/* A new local cell with rc = 1 and an uninitialized payload of `size` bytes.
   Never returns NULL: running out of memory panics with `out of memory` (10.4). */
VowCell *vow_rt_alloc(const VowCellType *type, uint32_t size);

/* Adds one to the count. */
void vow_rt_dup(VowCell *cell);

/* Subtracts one from the count. At zero it calls finalize, drops every child
   reported by children, and frees the cell. */
void vow_rt_drop(VowCell *cell);

/* True when the count is exactly one, so the caller may write the payload or
   reuse the cell in place. False for immortal cells. */
bool vow_rt_is_unique(const VowCell *cell);

/* Marks the cell and every cell reachable from it shared. Called on a value
   before it crosses to another task, while the sending task is its only owner.
   Cells already shared or immortal, and everything below them, are skipped. */
void vow_rt_mark_shared(VowCell *cell);

/* Frees a cell's memory without touching its count, payload or children.
   Used after code specialized for the cell's type has dropped the children. */
void vow_rt_free(VowCell *cell);
```

Generated code may inline the local and immortal cases of `dup`, `drop` and `is_unique` and call the runtime only for shared cells and for frees. Both paths must behave as described here.
