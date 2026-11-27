# The Vow language specification

This directory is the normative definition of Vow 1.0. A compiler is correct when it does what these chapters say, and the conformance suite in `conformance/` turns each rule into tests that cite the section they check.

## Chapters

| File | Chapter |
| --- | --- |
| [01-lexical.md](01-lexical.md) | 1. Lexical structure |
| [02-types.md](02-types.md) | 2. Types |
| [03-values.md](03-values.md) | 3. Values and ownership |
| [04-expressions.md](04-expressions.md) | 4. Expressions and statements |
| [05-patterns.md](05-patterns.md) | 5. Patterns |
| [06-functions.md](06-functions.md) | 6. Functions and items |
| [07-generics.md](07-generics.md) | 7. Generics and interfaces |
| [08-effects.md](08-effects.md) | 8. Effects |
| [09-contracts.md](09-contracts.md) | 9. Contracts |
| [10-errors.md](10-errors.md) | 10. Errors and panics |
| [11-modules.md](11-modules.md) | 11. Modules |
| [12-packages.md](12-packages.md) | 12. Packages |
| [13-concurrency.md](13-concurrency.md) | 13. Concurrency |
| [14-testing.md](14-testing.md) | 14. Testing and fakes |
| [15-stdlib.md](15-stdlib.md) | 15. Standard library contract |
| [16-diagnostics.md](16-diagnostics.md) | 16. Diagnostics and the command line |
| [17-formatting.md](17-formatting.md) | 17. Formatting |
| [18-ffi.md](18-ffi.md) | 18. C interop |

## Conventions

- Section numbers are stable. A section that is removed leaves its number unused; a new section takes the next free number in its chapter. Conformance tests cite sections as `// spec: 4.3` and the runner rejects a citation of a section that does not exist.
- "Must", "must not", "is an error" and "is rejected" are requirements on programs; the compiler reports a violation as a diagnostic with the code given. "The compiler", "the runtime" and "the toolchain" name requirements on implementations.
- A diagnostic code in parentheses, such as (E0404), is the code the compiler must report for that violation. Chapter 16 lists every code.
- Grammar fragments use an informal EBNF: `x?` optional, `x*` zero or more, `x+` one or more, `a | b` choice, quoted text literal. Grammar is illustrative where prose is more specific; prose wins.
- Paragraphs marked "Note" and sections marked non-normative explain intent and implementation strategy. They are not requirements.
- Code samples are Vow unless marked otherwise. Output shown after `// prints:` is exact.

## Status

The specification is written ahead of the compiler. `conformance/expected-fail.toml` lists what is not implemented yet, per backend.
