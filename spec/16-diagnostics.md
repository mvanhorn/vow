# 16. Diagnostics and the command line

## 16.1 Diagnostic values

A diagnostic is a structured value. Every front end renders the same value: terminal text (16.4), JSON (16.5), the language server, and the MCP server. A diagnostic has:

- a code (16.2) and a severity, `error` or `warning`;
- a message: one sentence, starting lowercase, naming the problem in the program's terms;
- a primary location (16.3), the place to change;
- zero or more labeled secondary locations (the other import in a cycle, the declaration a call refers to);
- zero or more notes, each one sentence of extra context;
- zero or more fixes (16.7).

An error stops the build; a warning does not. `--deny-warnings` turns warnings into errors.

## 16.2 Codes

Every diagnostic has a code of the form `E` or `W` followed by four digits. A code names one kind of problem forever: once released it is never reused for another, and a retired code stays in the catalog marked retired. Error code ranges group diagnostics by chapter:

| Range | Area |
| --- | --- |
| E01xx | lexical structure and syntax |
| E02xx | names, declarations and interfaces |
| E03xx | types and expressions |
| E04xx | effects |
| E05xx | patterns |
| E06xx | mutation and exclusivity |
| E07xx | contracts |
| E08xx | modules and packages |
| E09xx | concurrency |
| E10xx | C interop |
| E11xx | testing |
| W0xxx | warnings |

The catalog of 16.11 is normative: each listed code must be reported for the condition described, and no other code may be reported for it. A conforming compiler may add codes for conditions this specification does not name.

## 16.3 Locations

A location names a file and a span. Lines and columns are 1-based. Columns count Unicode scalar values, so a column means the same thing whatever the encoding of the editor. The JSON form also carries byte offsets. A span covers the smallest region that shows the problem: the call for an undeclared effect, the arm list for a non-exhaustive match, the token for a syntax error.

File paths are relative to the package root, or to the current directory for a single-file program, and use `/` on every OS.

## 16.4 Terminal rendering

```text
error[E0404]: call to `read` needs effect `fs`, which `load` does not declare
  --> src/config.vow:12:16
   |
12 |     let text = fs.read(path)?
   |                ^^^^^^^^^^^^^ needs `fs`
   |
   = note: `load` is declared at src/config.vow:10:1 with `uses io`
   = fix (suggestion): add `fs` to the effects of `load`
```

Color is used when standard error is a terminal and `NO_COLOR` is not set. The text content does not depend on color. Diagnostics are printed in order of file, then position.

## 16.5 JSON form

`vow check --json`, `vow build --json` and `vow test --json` (for compile errors) print one JSON document to standard output:

```json
{
  "schema": 1,
  "diagnostics": [
    {
      "code": "E0404",
      "severity": "error",
      "message": "call to `read` needs effect `fs`, which `load` does not declare",
      "primary": {
        "file": "src/config.vow",
        "line": 12, "column": 16, "end_line": 12, "end_column": 29,
        "start_byte": 301, "end_byte": 314,
        "label": "needs `fs`"
      },
      "secondary": [],
      "notes": ["`load` is declared at src/config.vow:10:1 with `uses io`"],
      "fixes": [
        {
          "message": "add `fs` to the effects of `load`",
          "safety": "suggestion",
          "edits": [
            { "file": "src/config.vow", "start_byte": 262, "end_byte": 262, "line": 10, "column": 42, "text": ", fs" }
          ]
        }
      ],
      "explain": "vow explain E0404"
    }
  ],
  "errors": 1,
  "warnings": 0,
  "truncated": false,
  "kind": "diagnostics"
}
```

`schema` is the version of this format; fields are only added within a schema version, and removing or changing a field increments it. `errors` and `warnings` count every diagnostic found. `--max N` limits the list to the first `N` diagnostics (default 200); when the list is cut, `truncated` is `true`, the counts still reflect the full set, and the output ends with that document rather than a partial one. Standard output contains nothing but the document.

## 16.6 Exit codes

| Code | Meaning |
| --- | --- |
| 0 | success |
| 1 | the program has errors (`check`, `build`, `run` before running), tests failed, `vow fmt --check` found unformatted files, or `main` returned `Err` (6.9) |
| 2 | the command line was invalid |
| 3 | the compiler failed internally (16.10) |
| 101 | the program panicked (10.5) |

Any other code from `vow run` is the program's own exit code from `proc.exit`.

## 16.7 Fix plans

A fix is a set of text edits with a message and a safety:

- `safe`: applying the fix to a program that has only this error makes that error go away, introduces no new error, and does not change the meaning of any part of the program that already compiled. Examples: `let` to `var` for E0601, inserting `inout` at a call site (E0603), replacing `'a'` with `"a"` (E0103), removing an unused import (W0002).
- `suggestion`: the fix is likely right but changes the program's interface or behavior, so a person or agent must decide. Examples: adding an effect to a signature (E0404), adding match arms (E0506), making an item `pub` (E0807).

Edits within one fix never overlap. Every fix of every diagnostic must satisfy its safety class; the conformance suite checks that applying every safe fix and checking again never produces a new error.

## 16.8 vow fix

`vow fix [path]` applies every safe fix of every diagnostic, repeating until no safe fix remains or ten rounds have passed, and then prints the remaining diagnostics. It never applies a suggestion. `vow fix --plan` prints the edits it would make, as JSON with `--json`, and changes nothing. `vow fix --code E0601` limits it to one code.

## 16.9 vow explain

`vow explain <code>` prints the catalog entry for a code: its title, what causes it, a minimal example that triggers it, and how to fix it. `vow explain --json <code>` prints the same as a JSON object. Every code the compiler can emit has an entry; an unknown code exits with code 2.

## 16.10 Internal compiler errors

When the compiler itself fails, it reports the failure as a diagnostic-like record and exits with code 3. With `--json`, standard output holds a document with `"kind": "compiler_bug"`, a `message`, the compiler version, and the input location being processed when it is known. The text form starts with `internal compiler error:` and asks for the failing input to be reported. An internal error is never reported as an ordinary diagnostic with a code.

## 16.11 Code catalog

Codes carried over from the prototype keep their numbers. `fix` names the safety of the fix that diagnostic carries, when it has one.

| Code | Title | Section | Fix |
| --- | --- | --- | --- |
| E0101 | unexpected character or invalid text | 1.1, 1.4 | |
| E0102 | integer literal out of range or malformed | 1.6 | safe for leading zeros |
| E0103 | single quotes | 1.8 | safe |
| E0104 | unterminated string | 1.8 | |
| E0105 | invalid escape sequence | 1.8.1 | |
| E0106 | bad string interpolation | 1.8.2 | suggestion |
| E0110 | unexpected token | 1.3, 1.7, 3.3 | |
| E0111 | top-level variable | 3.2, 6.1 | suggestion: make it `const` |
| E0112 | `self` not first | 6.5 | safe |
| E0113 | parameter without a type | 2.15, 6.3 | |
| E0114 | missing return type syntax | 2.15 | safe |
| E0115 | variant fields use parentheses | 2.13 | safe |
| E0116 | map type syntax | 2.9 | safe |
| E0117 | generics use square brackets | 1.10, 2.16 | safe |
| E0118 | no references or pointers | 1.10 | suggestion |
| E0119 | unclosed block | 4.1 | |
| E0120 | no `++` or `--` | 1.10 | safe |
| E0121 | chained comparison | 4.3 | safe |
| E0122 | `not`, `and`, `or` | 1.10 | safe |
| E0123 | keyword from another language | 1.5, 1.10 | safe where mechanical |
| E0124 | map literal needs `:` | 4.2 | safe |
| E0125 | match arm needs `=>` | 4.10 | safe |
| E0126 | closure syntax | 1.10 | safe |
| E0201 | naming convention for types, constants and type parameters | 1.4, 2.16 | safe |
| E0202 | duplicate definition | 6.1, 14.1 | |
| E0203 | private field | 2.12, 11.4 | suggestion |
| E0204 | `Self` outside impl | 6.5 | |
| E0205 | type parameter with arguments | 2.16 | |
| E0206 | `Never` outside a return type | 2.6 | |
| E0207 | interface used as a type | 7.3 | suggestion |
| E0208 | unknown type | 2.1 | suggestion: close match |
| E0209 | bound is not an interface | 7.2 | |
| E0210 | duplicate field | 2.12, 4.2 | |
| E0211 | empty enum | 2.13 | |
| E0212 | infinitely sized type | 2.12, 2.14 | |
| E0213 | duplicate parameter | 6.3 | |
| E0214 | `self` outside impl | 6.5 | |
| E0216 | duplicate method | 6.5 | |
| E0217 | missing interface method | 7.4 | suggestion: add stubs |
| E0218 | method signature does not match the interface | 7.4 | |
| E0219 | method not in the interface | 7.4 | |
| E0221 | `main` takes no parameters | 6.9 | |
| E0222 | ambiguous name | 2.13, 4.8 | suggestion: qualify |
| E0223 | unknown variant | 2.13 | suggestion: close match |
| E0224 | `self` in a non-method | 6.5 | |
| E0225 | type used as a value | 4.8 | |
| E0226 | module used as a value | 11.3 | |
| E0227 | unknown name | 11.5 | suggestion: close match or import |
| E0228 | wrong number of type arguments | 7.1 | |
| E0229 | module has no such item | 11.3 | suggestion: close match |
| E0230 | method called without a receiver | 6.5 | safe |
| E0231 | associated function called on a value | 6.5 | safe |
| E0232 | conflicting or orphan implementation | 6.5, 7.4, 7.7 | |
| E0233 | interface cannot be used with `any` | 7.10 | |
| E0234 | missing associated type | 7.6 | |
| E0235 | unknown associated type | 7.6 | |
| E0236 | name imported twice | 11.3 | suggestion: alias |
| E0237 | unknown loop label | 4.11 | |
| E0238 | unknown or misplaced attribute | 6.8 | |
| E0301 | mismatched types | 2.4, 4.4, 4.11 | suggestion: conversion |
| E0302 | wrong number of arguments | 4.8 | |
| E0303 | cannot negate this type | 4.4 | |
| E0304 | cannot compare these values | 4.5 | |
| E0305 | missing return value | 4.14 | |
| E0306 | ignored `Result` | 4.1, 10.2 | suggestion: `let _ =` |
| E0307 | missing interface implementation | 4.3, 7.2, 7.8 | |
| E0308 | cannot infer type | 2.8, 2.15 | suggestion: annotation |
| E0309 | `?` in a function that cannot return the error | 10.3 | suggestion |
| E0310 | unused value of a pure computation | 4.1 | suggestion: mutating counterpart |
| E0311 | variable read before assignment | 3.2 | |
| E0312 | `break` or `continue` outside a loop | 4.11 | |
| E0313 | not iterable | 7.9 | |
| E0314 | unknown field | 4.2, 4.8 | suggestion: close match |
| E0315 | not a function | 4.8 | |
| E0316 | unknown method | 4.8 | safe for known aliases |
| E0317 | wrong argument label | 4.8 | safe |
| E0318 | cannot index this value | 4.7 | suggestion |
| E0319 | enum used as a struct | 2.13 | |
| E0320 | missing struct fields | 4.2 | suggestion: add fields |
| E0323 | `let else` block does not diverge | 4.12 | |
| E0324 | invalid `main` return type | 6.9 | |
| E0326 | constant evaluation panicked | 6.7 | |
| E0401 | unknown effect | 8.1 | suggestion: close match |
| E0402 | misplaced `uses *` | 8.4 | |
| E0403 | extern function without `uses ffi` | 18.2 | safe |
| E0404 | undeclared effect | 8.3 | suggestion: add the effect |
| E0405 | effect in a constant | 6.7, 8.7 | |
| E0406 | effect or assignment in a contract | 8.7, 9.3 | |
| E0407 | `uses *` parameter escapes the call | 8.4 | |
| E0408 | implementation uses more effects than its interface method | 8.6 | |
| E0501 | refutable pattern where an irrefutable one is required | 5.8 | suggestion: `let else` |
| E0502 | pattern does not fit the type | 5.1, 5.2 | |
| E0503 | alternatives bind different names | 5.6 | |
| E0504 | wrong number of fields in pattern | 5.4 | |
| E0505 | incomplete struct pattern | 5.4 | safe: add `..` |
| E0506 | non-exhaustive match | 5.9 | suggestion: add arms |
| E0507 | more than one `..` in a list pattern | 5.5 | |
| E0601 | assignment to an immutable variable | 3.3 | safe |
| E0602 | invalid assignment target | 3.3 | |
| E0603 | missing or extra `inout` at a call site | 3.4 | safe |
| E0604 | closure assigns to a captured variable | 3.6 | |
| E0605 | overlapping `inout` arguments | 3.5 | |
| E0606 | `inout` argument is not mutable | 3.4 | safe |
| E0607 | mutating method on an immutable value | 3.4 | safe |
| E0701 | `result` outside `ensures` | 9.2 | |
| E0702 | `old` outside `ensures` | 9.2 | |
| E0703 | contract is not a `Bool` | 9.1 | |
| E0704 | implementation adds a `requires` clause | 9.5 | |
| E0801 | effect not allowed by the project's cap | 8.9, 12.1 | |
| E0802 | unknown effect in `vow.toml` | 12.1 | suggestion: close match |
| E0803 | module not found | 11.3 | suggestion: close match |
| E0804 | module imports itself | 11.3 | safe: remove |
| E0805 | import, dependency or constant cycle | 6.7, 11.7, 12.4 | |
| E0806 | invalid manifest | 12.1, 12.3 | |
| E0807 | private item used from another module | 11.4 | suggestion: add `pub` |
| E0808 | dependency exceeds its effect policy | 12.7 | |
| E0809 | package hash does not match the lockfile | 12.5 | |
| E0810 | package not found | 12.9 | suggestion: close match |
| E0811 | no version satisfies every requirement | 12.4 | |
| E0812 | name shadows a standard module | 11.3 | suggestion: alias |
| E0813 | lockfile is out of date | 12.5 | |
| E0814 | version bump too small for the API changes | 12.11 | |
| E0901 | value that is not sendable crosses tasks | 13.2, 13.4, 13.8 | |
| E0902 | malformed `select` | 13.5 | |
| E0903 | task scope escapes its block | 13.2 | |
| E1001 | type cannot cross the C boundary | 18.3, 18.4 | |
| E1002 | callback is not a plain function | 18.7 | |
| E1003 | handle release function has the wrong signature | 18.6 | |
| E1004 | extern block outside a binding file, or missing `@link` | 18.2, 18.8 | |
| E1101 | property test parameter type is not `Arbitrary` | 14.4 | |
| W0001 | unused variable | 3.2 | safe: prefix `_` |
| W0002 | unused import | 11.3 | safe: remove |
| W0003 | unreachable code | 4.14 | |
| W0004 | unreachable match arm | 5.9 | |
| W0005 | contract can never fail | 9.4, 14.8 | |
| W0006 | use of a deprecated item | 6.8 | |

E0215 and E0321 to E0322 and E0325 are unused in Vow 1.0 and reserved.

## 16.12 Command-line interface

The `vow` command provides:

| Command | Does |
| --- | --- |
| `vow run <file-or-dir> [-- args]` | build with the development backend and run |
| `vow build <file-or-dir> [-o out] [--release] [--target triple] [--debugger] [--unchecked-contracts]` | build a binary |
| `vow check <file-or-dir> [--json] [--max N]` | report diagnostics without building |
| `vow test [path] [--filter t] [--json] [--sim --seed N] [--record dir] [--replay dir] [--check-contracts]` | run tests (chapter 14) |
| `vow fmt [paths] [--check] [--print]` | format (chapter 17) |
| `vow fix [path] [--plan] [--json]` | apply safe fixes (16.8) |
| `vow explain <code>` | explain a diagnostic (16.9) |
| `vow query <question> ...` and `vow mcp` | answer questions about a program |
| `vow api [--diff old new]`, `vow add`, `vow release` | packages (chapter 12) |
| `vow ffi import <header>` | write C bindings (18.9) |
| `vow new <name>` | create a package |
| `vow --version` | print `vow <version>` |

`--backend cranelift` and `--backend llvm` choose the code generator for `run`, `build` and `test`. The default is Cranelift for development builds and LLVM for `--release`. A program's observable behavior, including output, exit codes, panic messages and traces, is the same on both backends; only speed and binary size differ.

`vow build --debugger` selects LLVM and emits source-level debug information without optimization. Adding `--release` enables release optimization. Keep the matching `.pdb` beside a Windows executable or the matching `.dSYM` beside a macOS executable when moving it to another machine.

`vow query` answers, as JSON, these questions: `definition <file>:<line>:<col>`, `references`, `callers <function>`, `type <file>:<line>:<col>`, `effects <function>` (the effects of every instantiation, through the whole call graph), and `contracts <function>`. `vow mcp` serves the same questions as MCP tools over standard input and output.

`vow fmt --print` writes the formatted text to standard output instead of changing files; `-` as the path reads standard input.
