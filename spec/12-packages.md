# 12. Packages

## 12.1 Packages and the manifest

A package is a directory with a `vow.toml` manifest and a `src/` source root (11.2). The manifest is TOML:

```toml
[package]
name = "acme/inventory"
version = "1.4.0"
vow = "1.0"

[dependencies]
"acme/kit" = { git = "https://github.com/acme/kit", version = "^1.2" }
"text/slug" = { url = "https://example.com/slug-2.0.1.tar.gz", version = "=2.0.1", as = "slugs" }
"local/util" = { path = "../util" }

[effects]
allow = ["io", "fs", "net", "clock"]

[policy]
"acme/kit" = ["fs"]
"text/slug" = []

[native]
libs = ["sqlite3"]
```

| Table | Meaning |
| --- | --- |
| `[package]` | `name` (12.2), `version` (semantic version), `vow` (the oldest language version the package needs); optionally `description`, `license`, `repository` (strings) and `authors` (a list of strings) |
| `[dependencies]` | dependencies by package name (12.3) |
| `[dev-dependencies]` | dependencies available only to `test` blocks |
| `[effects]` | `allow`: the cap on effects for the package's own code (8.9) |
| `[policy]` | per dependency, the most effects it may use (12.7) |
| `[native]` | native libraries for C interop (12.8, 18.8) |

Unknown tables and keys, and invalid values, are rejected (E0806) with the location in the manifest. An unknown effect name in `[effects]` or `[policy]` is rejected (E0802).

When `[effects]` is present, every function in the package is checked against the cap, and a function that uses an effect outside it is rejected (E0801) even if it declares the effect, at the call that performs it.

## 12.2 Package names and versions

A package name is `owner/name`: two segments of lowercase ASCII letters, digits and `-`, each starting with a letter. The owner namespaces names, so `acme/json` and `other/json` are different packages.

Versions are semantic versions, `MAJOR.MINOR.PATCH` with an optional `-pre` suffix. Version requirements are:

| Requirement | Matches |
| --- | --- |
| `^1.2.3`, `1.2.3` | `>=1.2.3, <2.0.0` (for `0.x`, `>=0.2.3, <0.3.0`) |
| `~1.2.3` | `>=1.2.3, <1.3.0` |
| `=1.2.3` | exactly `1.2.3` |
| `>=1.2, <1.5` | the intersection of the comparisons |

Pre-release versions match only requirements that name a pre-release of the same `MAJOR.MINOR.PATCH`.

## 12.3 Dependencies and sources

Each dependency names its source:

- `git`: a repository URL; versions are tags `v1.2.3` on that repository.
- `url`: an archive (`.tar.gz` or `.zip`) holding one version; the requirement must be exact.
- `path`: a directory on disk, for packages developed together. Path dependencies are not hashed or cached.

A dependency's local name, used in imports (11.3), is the last segment of its package name, or the value of `as`. Two dependencies with the same local name are rejected (E0806).

A package's own imports may use only its declared dependencies, not theirs.

## 12.4 Version selection

Vow uses minimal version selection. The build list is computed from the root package's requirements and, recursively, the requirements in the manifests of the selected versions: for each package, the selected version is the lowest version that satisfies every requirement on it in the build list. Resolution reads no registry index, involves no search, and gives the same result on every machine and every run.

When no version satisfies every requirement, resolution fails (E0811) and lists the conflicting requirements with the packages that state them. Only one version of each package is in a build. A dependency cycle between packages is rejected (E0805).

## 12.5 Lockfile

`vow.lock` records the result of resolution:

```toml
version = 1

[[package]]
name = "acme/kit"
version = "1.4.2"
source = "git+https://github.com/acme/kit#v1.4.2"
hash = "sha256:9f2c...e1"
```

Each entry holds the selected version, its exact source, and an algorithm-tagged content hash. The hash covers the package's file tree: SHA-256 over the concatenation, in byte order of the paths, of `path`, a zero byte, the decimal file length, a zero byte, and the file contents, for every file in the package except the `.git` directory. Path dependencies have no entry.

Every build verifies the hash of every fetched package. A mismatch stops the build (E0809) and names the package, the expected hash and the actual hash. `vow build --locked` also fails when the manifest's requirements no longer match the lockfile (E0813); without `--locked`, the toolchain updates the lockfile and reports what changed.

The lockfile is meant to be committed.

## 12.6 Fetching and the cache

Packages are fetched into a cache shared by all projects of the user, keyed by content hash, and are read-only once stored. Fetching runs no code from the package: Vow has no build scripts, install hooks or code generation at install time. Compiling a dependency runs only the compiler.

## 12.7 Effect policy

The `[policy]` table caps the effects each dependency may use. A dependency without an entry is not capped. The cap applies to the dependency's own code and to the code of the packages it depends on, checked through the whole call graph: a function of the dependency that, directly or through any chain of calls, performs an effect outside the cap is rejected (E0808). The primary location is the call, inside the dependency, that performs the effect; the diagnostic names the dependency and the effect, and its notes give the call path from the dependency's public function to that call. Since every function declares the effects it performs (8.3), a call from the dependency into a package it depends on is charged that function's declared effects, and is the call reported; code in such a package that the dependency never calls is not capped, so another package may still use it freely.

Effects that reach a dependency's code from the caller, through `uses *` parameters (8.4) and type arguments (8.5), belong to the caller, not to the dependency.

Native code is not effect-checked (18.1). A dependency that calls, directly or transitively, any function bound to native code counts as using every built-in effect, so its cap must allow all nine of them; any narrower cap is rejected (E0808) with the call path to the bound function. Every call into native code has the `ffi` effect (18.1), so the check is made on effects: a call in the dependency that uses `ffi`, including one to a Vow function that declares `uses ffi`, counts as reaching native code.

A dependency's own `[effects]` cap, if it has one, applies to it as well; the stricter of the two wins.

## 12.8 Native libraries

`[native] libs` names system C libraries the package links (18.8). On Linux, a build whose package graph declares any native library links dynamically against the system C library (glibc mode); a build with none links statically. The choice is automatic and is reported by `vow build --verbose`.

## 12.9 vow add

`vow add owner/name` adds a dependency with the newest released version as a `^` requirement, then resolves and updates the lockfile. Before changing any file it checks that the package exists at its source. When it does not, `vow add` changes no file, exits with code 1, and reports E0810 in the JSON form of 16.5 when `--json` is given. Agents often invent plausible package names; this check stops an invented name from reaching the manifest.

`vow add owner/name@1.2` adds `^1.2`. `vow add --path ../util` and `vow add --git URL` add those sources.

## 12.10 API diff and semantic versioning

`vow api` prints a package's public interface: every `pub` item with its signature, including parameter names, effects, contracts, fields of public structs and variants of public enums. `vow api --diff <old> <new>` compares two versions (git revisions or directories) and classifies each change:

| Change | Class |
| --- | --- |
| removing or renaming a public item, parameter or field | breaking |
| changing a parameter, return, field or variant type | breaking |
| adding an effect to a public function | breaking |
| adding or strengthening a `requires` clause | breaking |
| adding a required interface method, or a variant to a public enum | breaking |
| adding a public item, or a default interface method | minor |
| removing an effect, or adding an `ensures` clause | minor |
| changes to bodies and private items only | patch |

The output is human-readable by default and JSON with `--json`, one record per change with its class, the item and the old and new signatures.

## 12.11 vow release

`vow release <version>` compares the package against its previous release tag with the API diff and refuses a version smaller than the changes require (E0814): a breaking change needs a major bump (a minor bump below `1.0.0`), a minor change at least a minor bump. On success it updates `[package] version` and creates the tag `v<version>`; it does not publish anything.
