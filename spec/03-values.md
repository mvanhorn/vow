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

A type parameter is sendable only when it is bounded by `Send` (`T: Send`). A function type is not `Send`, because it says nothing about what its closures capture; a function value is sendable when the compiler can see which closure or named function it is (a closure written there, a named function, or a local bound to one) and that closure's captures are sendable. A function value of unknown origin, such as a parameter of function type, a list element, a field or a value received from a channel, is not sendable (E0901). A function that spawns a function it is given takes it as a type parameter bounded by both a function type and `Send`, `F: fn() -> T + Send`; each argument passed for it is then checked by what it captures.

## 3.9 Lifetime and release

A value lives as long as some variable, collection, closure or task can still reach it. Values cannot form cycles, because there are no references; release therefore never needs a collector.

When a handle's last copy becomes unreachable, its release function runs exactly once. It runs no earlier than the last use of the handle and no later than the end of the block in which the last copy's owner goes out of scope, or the end of the expression statement that produced a temporary copy. Programs that need a resource released at a precise point call its `close()`.

When the program exits normally, every remaining handle is released. When it exits by a panic (10.5) or by `proc.exit` (15.11), handles are not released; the operating system reclaims them.

## 3.10 Implementation model (non-normative)

The reference implementation stores the contents of strings, lists, maps, sets and other collections, the captures of escaping closures, and the recursive fields of recursive enums in reference-counted heap cells, following Perceus and Lean 4. Everything else is stored inline (3.11). The compiler inserts reference count operations, infers when a parameter can be borrowed without counting, and reuses a cell in place when its count is one. A write to a shared cell copies it first (copy on write), so `a.push(4)` above copies `a`'s storage once and later pushes do not copy again.

Reference counts are non-atomic while a cell is reachable from one task. Before a value crosses to another task (13.8), its cells are marked shared and use atomic counts from then on, in every task, including the sender when it keeps using the value. A cell stored into a shared cell is marked shared before it is stored, so a shared cell never holds a local one. 3.12 gives the exact rules.

These choices are invisible to programs except through time and memory use. A conforming implementation may use any strategy that preserves the semantics of this chapter.

## 3.11 Cost guarantees

Value semantics describe what a program means, not what it costs. A conforming implementation meets these bounds in release builds, so that idiomatic Vow pays nothing for value semantics that equivalent Rust code would not pay:

- Integers, floats, `Bool`, `()`, and structs, tuples and enums built only from them are stored inline, in registers, on the stack or inside their container. Creating, copying, passing or returning them never allocates.
- Assigning a value, passing it as an ordinary argument, returning it, storing it in a collection and capturing it in a closure never copy a string's or collection's contents, so their cost does not grow with its length. Inline aggregates are copied byte for byte, as in Rust. Contents are copied only by the first write to storage that another live value still shares (3.10), by a capacity-growth copy (next item), and by slicing a list whose element type contains a handle (below).
- An `inout` argument (3.4) and an `inout self` receiver are passed by address. Copy-in, copy-out never copies the value.
- Writing through a place whose storage is not shared, such as `xs.push(x)`, `s += t`, `xs[i] = v` or `m[k] = v` on a value no other live value shares, updates the storage in place, with one exception: when an append or insert needs more room than the storage's capacity, the contents may move to a larger allocation (a capacity-growth copy). Capacity grows geometrically, by a factor of at least 1.5, so the cost of appends is amortized constant per element or byte appended: `xs.push(x)` and `m[k] = v` take amortized constant time, and `s += t` takes amortized time proportional to the length of `t`, never to the length of `s`.
- Slicing a list or string (4.7) does not copy its elements. The slice shares the original's storage until one of them is written. The exception is a list whose element type contains a handle (3.7), directly or inside a struct, enum, tuple, collection or closure capture: slicing it copies the selected elements into new storage, which costs time proportional to the slice's length, so that the slice does not keep the excluded handles alive (3.9).
- Iterator chains over built-in collections (7.9) and calls of generic functions (7.11) allocate and dispatch no more than the same loop written by hand for the concrete types: `collect` allocates only its result, and only a call through `any I` (7.10) dispatches at run time.
- A closure passed as an argument that does not outlive the call does not allocate its captures, and a call of a closure whose body is known at compile time is a direct call.
- A value sent to another task (13.8) or returned through `join` is moved, without copying, when the sender does not use it again.
- Printing and interpolation (1.8.2, 2.17) write a value's printed form straight into the output or result string, with no intermediate string, when every implementation of `Show` on the formatting path writes through `write_to`: built-in types, derived implementations and implementations that define `write_to` (7.7) do. Containers and derived implementations write their elements and fields through the elements' own `write_to`, so the guarantee holds for a value exactly when it holds for each of its parts. An implementation that defines only `show` produces its text through the default `write_to`, which allocates that part's string; a derived `Show` with a field of such a type allocates for that field and for nothing else.
- Effect operations in a program that installs only default handlers are direct calls (8.9).

Run-time checks the specification requires (integer overflow 4.4, bounds 4.7, contracts 9) remain, but a check the compiler proves can never fail may be removed, since removing it is unobservable.

Note: these bounds are what the release-runtime benchmarks hold Vow to against Rust and Go. A program the guarantees cover that is slower than its Rust equivalent is a compiler bug, not a language cost.


## 3.12 Reference-count cell layout

This section fixes the binary layout and runtime interface of the reference implementation's heap cells (3.10), so that generated code and the runtime platform layer can be built separately. Programs cannot observe it, and another conforming implementation may choose differently. All supported targets are 64-bit. The design follows Lean 4's `lean.h`.

A cell is a 16-byte header followed by its payload. A pointer to a cell points at the header; the payload starts 16 bytes after it and is 16-byte aligned.

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 0 | 4 | `rc` | signed 32-bit reference count, described below |
| 4 | 4 | `reserved` | zero; generated code neither reads nor writes it |
| 8 | 8 | `type` | pointer to the cell's type descriptor |

The header does not record the payload size. The runtime's allocator records each allocation's size itself, so a payload may be any size up to the allocator's limit, including more than 4 GiB.

### Count states

The sign of `rc` carries the shared flag, so no separate flag word exists:

- `rc > 0`: the cell is local. Only the task that owns it can reach it. The count is `rc`.
- `rc < 0`: the cell is shared (3.10, 13.8). Any task may hold references to it. The count is `-rc`.
- `rc == 0`: the cell is immortal. Counting operations do nothing, it is never freed, and it is never unique. Only cells in static data, such as string literals, are immortal, and an immortal cell holds only immortal cells. No count operation ever makes a cell immortal.

A cell becomes shared only by `vow_rt_mark_shared` and never becomes local again, even when its count returns to one.

Invariant: every cell held in the payload of a shared cell is shared or immortal, and every cell held in the payload of an immortal cell is immortal. Generated code and the runtime keep it with the store rule below.

### Count transitions

Each operation below acts on one reference that the caller owns, except where it says otherwise. "Away from zero" and "toward zero" describe the change to `rc` itself.

| Operation | Local (`rc > 0`) | Shared (`rc < 0`) | Immortal |
| --- | --- | --- | --- |
| dup | plain store of `rc + 1`; traps when `rc == 2147483647` | checked compare-and-swap loop from `rc` to `rc - 1`, away from zero; traps when `rc == -2147483647` | nothing |
| drop | plain store of `rc - 1`; at zero the cell is released | atomic add of `+1`, toward zero, with release ordering; when the old value was `-1` the cell is released after an acquire fence | nothing |
| is unique | `rc == 1` | acquire load, `rc == -1` | false |

A trap is a panic with the message `reference count overflow` (10.4). The count never wraps and never saturates, so overflow can neither free a live cell nor leak one, and it never stops a cell's descendants from being marked shared or its handles from being finalized (3.9). The shared increment uses compare-and-swap rather than an unchecked atomic add because an unchecked add could carry the count past the limit between the check and the update, when two tasks increment at once. The compare-and-swap may use relaxed ordering, since a task can only duplicate a reference it already holds.

Releasing a cell calls the type's `finalize`, then drops every child the type's `children` reports, then frees the cell. The runtime asks `children` for the children before it calls `finalize`, because a finalizer may free memory the children are read from (a list's element buffer), but it drops them only after `finalize` returns. When the shared count reaches zero, no other task holds a reference, so the cell is released without further synchronization.

Probes: every read of `rc` that decides between the local, shared and immortal paths is a relaxed atomic load, because a cell that has been marked shared may be updated by another task at the same moment. Once the probe reads `rc > 0`, the plain local updates in the table are safe, because only the current task can reach a local cell. Generated code may make the probe itself a plain load only for a cell the compiler proves is confined to the current task, such as a cell it allocated and has not yet stored, sent or passed to unknown code. On the supported targets a relaxed atomic load compiles to an ordinary load, so the probe costs nothing on the local path.

Uniqueness: `is unique` answers only for a reference the caller owns and has counted. A borrowed reference (3.10) is not counted, so the count can be one while the borrowed value's owner still uses it; generated code that holds only a borrowed reference duplicates it, or copies the payload, before testing uniqueness for an in-place write or reuse. When the caller owns the only reference to a shared cell, no other task can gain one, so the in-place write that follows needs no further synchronization.

### Store rule

Before generated code stores a cell pointer into the payload of a shared cell, which it may write only while it owns the only reference, it calls `vow_rt_mark_shared` on the cell being stored. This includes reusing a unique shared cell in place (reset and reuse) and every write a copy-on-write path makes into a shared cell it owns. A store into a local cell needs no marking.

Without this rule, a task could store a local child into a unique shared parent, send the parent again, and have `vow_rt_mark_shared` skip the already shared parent, leaving the local child reachable from two tasks with non-atomic counts.

### Crossing tasks

Before a value crosses to another task (13.8), the sending task calls `vow_rt_mark_shared` on every cell the value holds. It does so whether the value is moved or copied: when the sender keeps using the value, it duplicates the references it sends, and its own remaining references then take the shared path. Marking happens while every cell being marked is local, so only the sending task can reach it.

The transfer itself publishes with release ordering and receives with acquire ordering: a channel send, the start of a spawned task with its captures, and a task's result returned through `join` each happen before the receiving task's first access to the value. So every store `vow_rt_mark_shared` makes, and every payload store before it, is visible to the receiver before it reads any count.

### Type descriptor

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

### Runtime interface

The runtime platform layer exports these functions with the C calling convention of each target. Sizes are `uint64_t`, which is the size of a pointer on every supported target, including Windows. Predicates return `uint32_t` holding exactly 0 or 1, never C `bool`, because targets lower a `bool` return differently (Apple arm64 zero-extends an `i1` result and Linux arm64 does not), and generated code from both backends must read the same value.

```c
/* A new local cell with rc = 1 and an uninitialized payload of `size` bytes.
   Never returns NULL: a size the allocator cannot satisfy panics with
   `out of memory` (10.4). */
VowCell *vow_rt_alloc(const VowCellType *type, uint64_t size);

/* dup in the transition table: adds one to the count of a local or shared
   cell. Panics with `reference count overflow` instead of exceeding
   2,147,483,647. */
void vow_rt_dup(VowCell *cell);

/* drop in the transition table: subtracts one from the count. At zero it
   calls finalize, drops every child reported by children, and frees the
   cell. children is called before finalize; the children it reports are
   dropped after. */
void vow_rt_drop(VowCell *cell);

/* 1 when the count is exactly one, so the caller may write the payload or
   reuse the cell in place; 0 otherwise, and 0 for immortal cells. The
   caller must own a counted reference to the cell. */
uint32_t vow_rt_is_unique(const VowCell *cell);

/* 1 when the cell is shared (rc < 0), 0 otherwise. A relaxed atomic probe;
   generated code calls it, or inlines it, before a store into a payload to
   apply the store rule. */
uint32_t vow_rt_is_shared(const VowCell *cell);

/* Marks the cell and every local cell reachable from it shared, by negating
   each local rc. Called by the only task that can reach those cells: on a
   value before it crosses to another task, and on a cell before it is stored
   into a shared cell. Cells already shared or immortal are skipped with
   everything below them, which the invariant makes safe. */
void vow_rt_mark_shared(VowCell *cell);

/* Frees a cell's memory without touching its count, payload or children.
   Used after code specialized for the cell's type has dropped the children. */
void vow_rt_free(VowCell *cell);
```

Generated code may inline the local and immortal cases of `dup`, `drop`, `is_unique` and `is_shared`, with the probes described above, and call the runtime only for shared cells and for frees. Both paths must behave as described here.
