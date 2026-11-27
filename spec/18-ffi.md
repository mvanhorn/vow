# 18. C interop

## 18.1 Overview

Vow calls C through binding files: ordinary `.vow` modules that declare C functions, types and constants in `extern` blocks. Bindings are written by `vow ffi import` from a C header (18.9) or by hand, committed, and reviewed like any other code. Headers are never read at compile time.

Every call into C has the `ffi` effect. Native code is outside Vow's checking: it can do anything, so effect policy treats a dependency that reaches native code as using every effect (12.7), and fakes cannot intercept it (8.8). Values never cross into C as reference-counted pointers; they are copied or passed as handles.

## 18.2 Extern blocks

```vow
@link("sqlite3")
extern {
    fn sqlite3_libversion() -> ffi.CStr uses ffi
    fn sqlite3_open(filename: ffi.CStr, db: ffi.Out[ffi.Ptr]) -> ffi.I32 uses ffi
    @c_name("sqlite3_close_v2")
    fn sqlite3_close(db: ffi.Ptr) -> ffi.I32 uses ffi
}
```

An `extern` block declares functions with C linkage. Each declaration has parameter and return types from 18.3 and no body. Each must declare `uses ffi` (E0403, safe fix), and may declare nothing else. `@c_name` gives the C symbol when the Vow name differs. Functions from the C standard library need no `@link`; any other library is named with `@link` on the block (E1004 when a symbol has no library and is not in the C standard library of every supported target). `extern` blocks may appear in any module; `vow ffi import` writes them to a module of their own.

Extern functions are private unless marked `pub`. A binding file usually keeps them private and exposes safe Vow wrappers.

## 18.3 C types

The `ffi` module provides types that have a fixed C representation:

| Vow | C |
| --- | --- |
| `ffi.I8`, `ffi.I16`, `ffi.I32`, `ffi.I64` | `int8_t` to `int64_t` |
| `ffi.U8`, `ffi.U16`, `ffi.U32`, `ffi.U64` | `uint8_t` to `uint64_t` |
| `ffi.CInt`, `ffi.CUInt`, `ffi.CLong`, `ffi.CULong`, `ffi.CSize`, `ffi.CChar` | the target's `int`, `unsigned`, `long`, `unsigned long`, `size_t`, `char` |
| `ffi.F32`, `ffi.F64` | `float`, `double` |
| `ffi.Bool` | `bool` |
| `ffi.Ptr` | `void *`, opaque |
| `ffi.CStr` | `const char *` to a NUL-terminated string |
| `ffi.Buf` | `const uint8_t *` plus a length, passed as two arguments |
| `ffi.MutBuf` | `uint8_t *` plus a length, passed as two arguments |
| `ffi.Out[T]` | `T *` written by the callee |
| `ffi.FnPtr[fn(...) -> R]` | a C function pointer |
| an `extern struct` or `extern enum` | the declared C struct or enum |

The integer and float `ffi` types are aliases of the matching Vow types (`ffi.I32` is `Int32`, `ffi.F64` is `Float`), so values convert as in 2.2. `ffi.CInt`, `ffi.CLong` and the other target-dependent types are distinct types whose width depends on the target. Integer literals may be used for them directly (1.6); `x.to_int()` converts one to `Int` and `ffi.CInt.from_int(n)` converts from `Int`, panicking when the value does not fit. They print in decimal. Any other type in an extern signature, including `Str`, lists and ordinary structs, is rejected (E1001).

## 18.4 Passing values

- A `Str` passed for an `ffi.CStr` parameter is copied into a NUL-terminated buffer that is valid for the duration of the call and freed after it. A `Str` containing a zero byte is rejected at run time with a panic `string contains a NUL byte`. Changing the Vow string after the call cannot affect what C saw.
- A `[Byte]` passed for `ffi.Buf` is a borrowed view valid for the duration of the call. For `ffi.MutBuf` the argument is `inout`, and the callee's writes appear in the list when the call returns (3.4).
- An `ffi.CStr` returned from C is read by `ffi.CStr.to_str(self) -> Result[Str, Utf8Error]`, which copies it; Vow never frees it. Ownership of returned memory is the binding's responsibility, usually through a handle (18.6).
- `ffi.Out[T]` arguments are written `inout` at the call site and receive the value C stored.

C must not retain a pointer from a call after the call returns. Code that needs C to keep data uses a handle that owns C-allocated memory.

## 18.5 Structs, enums and constants

`extern struct Name { field: CType, ... }` declares a struct with C layout, fields in order, using the target's C alignment rules. Its fields may only have the types of 18.3. Extern structs are copied by value across calls, like any Vow value.

`extern enum Name: ffi.CInt { A = 0, B = 1 }` declares a C enum as a set of named integer constants of the given type. Converting an integer to the enum checks the value and returns `Name?`.

Constants from headers are ordinary Vow constants: `pub const SQLITE_OK: Int32 = 0`.

## 18.6 Handles

```vow
extern handle Db = ffi.Ptr release sqlite3_close_handle
```

`extern handle Name = ffi.Ptr release f` declares a handle type (3.7) wrapping a C pointer. `f` must be a function `fn(ffi.Ptr) uses ffi` in the same module (E1003). When the last copy of a handle goes away (3.9), `f` is called exactly once with the pointer. `Name.wrap(p: ffi.Ptr) -> Name` creates a handle, and `h.raw() -> ffi.Ptr` reads the pointer for passing to C.

Handles are not sendable unless declared `@sendable` (6.8), because C libraries often require their objects to stay on one thread. Marking a handle `@sendable` asserts that the C library permits use from any thread.

## 18.7 Callbacks

A C function pointer parameter, `ffi.FnPtr[fn(ffi.Ptr, ffi.I32) -> ffi.I32]`, accepts a named Vow function whose signature uses only the types of 18.3 and that captures nothing. Closures are rejected (E1002); pass state through the C library's user-data pointer, typically an `ffi.Ptr` obtained from a handle. A callback runs on whatever thread C calls it from; it may use only `ffi` and must not panic. A panic inside a callback aborts the process with the panic report.

## 18.8 Linking

`@link("name")` and the manifest's `[native] libs` (12.8) name the libraries to link. The toolchain links C libraries with its bundled linker:

- On Linux, a build that links any native library uses the system C library dynamically (glibc mode) so that distribution libraries can be loaded; otherwise programs are linked statically against musl.
- On macOS, libraries are found in the SDK paths and `/usr/local/lib` and `/opt/homebrew/lib`; frameworks are named `@link("framework:Security")`.
- On Windows, libraries are linked through import libraries found next to the DLL or in the paths given by `VOW_LIB_PATH`.

A missing library fails the build with the library name and the paths searched.

## 18.9 Header import

`vow ffi import <header.h> [-o bindings.vow] [--link name] [--only pattern] [-I dir]` reads a C header with the bundled C front end and writes a binding file:

| C | Vow |
| --- | --- |
| function prototypes | `extern` functions with `uses ffi` |
| structs with complete definitions | `extern struct` |
| opaque structs used through pointers | `ffi.Ptr` |
| enums | `extern enum` |
| `#define` integer and string constants, `const` globals | `const` |
| function pointer typedefs | `ffi.FnPtr[...]` |
| `char *` parameters and returns | `ffi.CStr` |
| other pointers | `ffi.Ptr`, `ffi.Out[T]` for out-parameters |

Declarations that cannot be expressed (variadic functions, bit fields, unions, macros with code) are listed as comments in the generated file with the reason, and skipped. The toolchain bundles the C standard headers of every supported target, so headers that include `<stdint.h>`, `<stdio.h>` and other standard headers import with no system SDK installed. The output is deterministic and formatted (chapter 17).

## 18.10 Threads and blocking

An extern call may block. The runtime moves other tasks off the calling thread while it does (13.9), so a slow C call does not stall the program. An extern call is not a park point: it cannot be cancelled, and a task inside one notices cancellation only after it returns.
