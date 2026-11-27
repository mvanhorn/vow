# Vendored crates

The compiler's query engine is [Salsa](https://github.com/salsa-rs/salsa), which is pre-1.0 and changes its API between releases. It is pinned to one exact version and its source is kept here, so a release, yank or registry change upstream cannot change what the compiler builds against.

| Crate | Version | Source |
| --- | --- | --- |
| `salsa` | 0.28.6 | crates.io, with its tests, benches and examples removed from the manifest |
| `salsa-macros` | 0.28.6 | crates.io |
| `salsa-macro-rules` | 0.28.6 | crates.io |

The root `Cargo.toml` points `[patch.crates-io]` at these directories and pins `salsa = "=0.28.6"`. Their own dependencies come from crates.io at the versions in `Cargo.lock`.

Compiler crates use Salsa only through `vow_db`'s database type and inputs; the queries themselves are ordinary `#[salsa::tracked]` functions in `vow_hir` and `vow_types`.

To upgrade: copy the new version's `src/`, `Cargo.toml` and license files here, remove the `[[test]]`, `[[bench]]`, `[[example]]` and `[dev-dependencies]` sections from `salsa/Cargo.toml`, update the pin and this table, and run the whole test suite.

Licenses: Salsa is dual licensed under Apache-2.0 and MIT; the license files are next to each crate.
