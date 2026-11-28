# 8. Effects

## 8.1 Built-in effects

An effect is a kind of interaction with the world outside the program's values. Vow has nine built-in effects:

| Effect | Covers |
| --- | --- |
| `io` | standard input, output and error; the terminal |
| `fs` | files, directories, file metadata, file watching |
| `net` | sockets, DNS, TLS, HTTP |
| `clock` | wall-clock time, monotonic time, sleeping, timers |
| `rand` | randomness from the operating system and the default generator |
| `env` | environment variables, command-line arguments, the current directory |
| `proc` | starting and controlling processes, exiting, signals |
| `task` | spawning tasks (chapter 13) |
| `ffi` | calling C code (chapter 18) |

There are no user-defined effects. Naming any other effect is rejected (E0401).

A function with no effects is pure: given the same arguments it returns the same result and changes nothing outside its `inout` parameters. Panicking, allocating memory and communicating over channels are not effects.

## 8.2 Declaring effects

A function lists the effects it may perform after its return type:

```vow
import fs

fn save(path: Str, text: Str) -> Result[(), fs.FsError] uses fs {
    fs.write(path, text)
}

fn main() uses io, fs {
    match save("out.txt", "hello") {
        Ok(_) => print("saved"),
        Err(e) => print("failed: {e}"),
    }
}
```

The list is a set: order and repetition do not matter, and `vow fmt` sorts it in the order of the table in 8.1. Function types carry effect sets the same way (2.11).

## 8.3 Effect checking

The effects of a function body are the union of the effects of every call it makes, including calls inside closures that the body calls, and the effects of the operations it performs directly. Every effect of the body must be declared in the signature. A call that needs an undeclared effect is rejected (E0404), and the diagnostic points at the call, names the effect, and offers adding `uses <effect>` to the enclosing function as a suggestion-only fix (16.7), because widening a signature changes the function's interface.

Declaring an effect that the body does not use is allowed and is not a warning; it reserves the right to use it later without changing the interface.

Because every effect is checked through every call, a non-generic function's signature lists everything it can do to the outside world. Chapter 12 uses this to limit what dependencies may do.

## 8.4 Effect forwarding

A higher-order function that calls a function-typed parameter can forward that parameter's effects instead of declaring them:

```vow
fn each(xs: [Int], f: fn(Int) uses *) {
    for x in xs {
        f(x)
    }
}

fn main() uses io {
    each([1, 2], fn(x) => print(x))
}
```

`uses *` on a parameter's function type means the argument may have any effects. Calling the parameter inside the body needs no declaration. At each call site, the call's effects are the callee's declared effects plus the effects of the arguments passed for `uses *` parameters; above, the call to `each` has effect `io`.

`uses *` is allowed only on the function type of a parameter (E0402). A `uses *` parameter may be called, passed on to another `uses *` parameter, and captured by closures that are themselves only called or passed on during the call. Storing it in a value that outlives the call, returning it, or sending it to another task is rejected (E0407).

## 8.5 Effects in generic code

A generic function forwards the effects of the operations it performs through its type parameters, the same way `uses *` does for parameters: calling a value whose type is a type parameter with a function bound, and calling an interface method through a bound. Its signature declares only the effects of its own operations. At each instantiation, the effects of a call are the declared effects plus the effects of the instantiated operations.

Calling an interface method through a bound inside a generic function needs no declaration, even when the interface method declares effects; at an instantiation the call charges the declared effects of the implementation's methods of the bounded interfaces (a default method that the implementation does not override charges the interface method's), and an instantiation with `any I` charges the interface methods' declared effects.

The iterator adapters of 7.9 take their closure as a `uses *` parameter (8.4), so creating an adapter has the closure's effects: `lines.iter().map(fn(l) => log(l))` has the effects of `log` where it is written, whether or not it is consumed in the same function, and consuming it adds none. Charging the effects where the closure is handed over keeps them in the signature of the function that chose the closure, even when the adapter is returned and consumed elsewhere.

`vow query effects` (16.12) reports the effects of each instantiation.

## 8.6 Effects in interfaces

An interface method's declared effects are an upper bound for every implementation. An implementation that uses an effect the interface method does not declare is rejected (E0408). A call through a bound or a concrete type has the implementation's declared effects; a call through `any I` has the interface method's declared effects.

An interface method may declare `uses *`, meaning implementations may use any effects; such a method is callable through bounds and concrete types, with the implementation's effects, and not through `any I` (7.10). `Iterator.next` is declared this way.

## 8.7 Pure contexts

Constant initializers (6.7) and contracts (chapter 9) must be pure. An effectful call in a constant initializer is rejected (E0405); in a contract (E0406).

## 8.8 Handler tables

Each effect is a set of operations, such as `fs.read_file`, `fs.write_file`, `clock.now` and `net.connect`. The standard library's effectful functions are written in terms of these operations (chapter 15 lists them per module), and every effect a Vow program performs reaches the outside world through one of them.

Each task has a handler table that maps every effect to a handler implementing its operations. The default handlers perform the operations on the operating system. A task started with `spawn` inherits a copy of its parent's table. The testing library installs other handlers, the fakes of 14.5, for the duration of a call; inside that call every operation of the effect goes to the fake, including operations performed by dependencies and by tasks spawned during the call, and no operation of that effect reaches the operating system.

The `ffi` effect has no handler table. Native code runs as native code and cannot be faked or recorded (18.1).

Note: release builds in which no handler other than the default is ever installed compile effect operations to direct calls, so production code pays nothing for this indirection.

## 8.9 Effect caps

A project's manifest may cap the effects of all of its code, and each dependency's effects separately. A function that uses an effect outside the cap is rejected even when its own signature declares the effect (E0801). Caps and dependency policies are specified in 12.7.
