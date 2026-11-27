# Hazards

Each directory holds the same seeded bug in Vow, Go, Rust, Zig and C: a mistake agents commonly make. `run.py` builds each in release mode and records whether the toolchain rejects it at compile time, whether the language makes the bug impossible (the program prints the intended `expected.txt`, checked over 5 runs), whether it fails loudly at runtime, or whether it runs silently with wrong or nondeterministic output.

This suite is not neutral. Most cases are the hazards Vow was designed against, so read it as "what Vow's design buys", not as a general ranking. `index_oob` is a control where all three behave the same, and `map_order` is a case where Vow is better only because its maps keep insertion order. Compiler warnings that still produce a binary count as silent (rustc warns on `ignored_error` and `discarded_result`).
