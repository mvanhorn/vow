# 11. Modules

## 11.1 Files and modules

Each `.vow` file is a module. A module's name is its file name without the extension, and its path is the path of the file relative to the package's source root (11.2) with `/` replaced by `.`: `src/net/retry.vow` is the module `net.retry`. Module names follow the identifier rules for lowercase names (1.4); a file whose name is not a valid module name cannot be imported (E0803).

A directory is not a module by itself; `net/` exists only to group `net.retry` and its siblings.

## 11.2 Programs and package roots

A program is compiled from an entry point:

- A single file: `vow run main.vow`. The file's directory is the source root, and sibling files can be imported.
- A package directory holding `vow.toml` (12.1): the source root is `src/`, and the entry module is `src/main.vow` for a program. A package without `src/main.vow` is a library.

`vow run <dir>`, `vow build <dir>` and `vow test <dir>` accept a package directory. When given a directory without `vow.toml`, they treat `main.vow` in that directory as the entry file.

## 11.3 Imports

```text
import_decl = "import" module_path ("as" name)?
            | "import" module_path "." "{" name ("as" name)? ("," name ("as" name)?)* "}"
```

`import util.text` makes the module available as `text`, the last segment of its path, and its public items as `text.name`. `import util.text as t` names it `t`. `import util.text.{slug, title as heading}` brings the named public items into scope directly.

An import path names, in this order of lookup:

1. a module of the current package, relative to the source root;
2. a dependency declared in the manifest, by its local name (12.3), followed by a module path inside it: `import kit.http`, and `import kit` for the dependency's root module `src/lib.vow`;
3. a standard library module (11.6).

Two of these may not share a first segment: a dependency or local module named like a standard library module is rejected (E0812) unless the manifest gives the dependency a different local name. An import that resolves to nothing is rejected (E0803), with close matches. Importing a module into itself is rejected (E0804). Two imports that introduce the same name are rejected (E0236).

Imports appear at the top of a file, before other items. An unused import is a warning (W0002) with a safe fix that removes it.

## 11.4 Visibility

Items are private to their module by default. `pub` makes an item visible to every module that can import its module, including other packages. `pub(pkg)` makes it visible to every module of the same package and to no other package.

Struct fields have their own visibility, private by default (2.12). A struct with any private field cannot be built with a literal outside its module (E0203); provide a constructor.

Using a private item from another module is rejected (E0807), and the diagnostic offers adding `pub` to the item as a suggestion-only fix, because it widens the item's module's interface.

An interface implementation is visible wherever both the interface and the type are visible.

## 11.5 Name resolution

A name is resolved in this order: local variables and parameters, innermost scope first; items of the current module; items brought in by `import ... .{...}`; module names from imports; the prelude (6.10). A local name shadows an item of the same name. An unknown name is rejected (E0227) with close matches from every scope, including the public items of standard modules that are not imported, so `print(sqrt(2.0))` suggests `import math`.

Within a module, items are visible regardless of declaration order (6.1).

## 11.6 Standard modules

The standard library's modules (chapter 15) are imported by name: `import fs`, `import json`, `import time`. Their names are reserved as first segments of import paths (11.3). The prelude (6.10) needs no import.

## 11.7 Import cycles

Modules form a directed graph through their imports. A cycle in that graph, within a package, is rejected (E0805). The cycle is reported once: the primary location is the import that closes the cycle when modules are visited depth-first in import order from the entry module, and the other imports of the cycle are secondary locations. Packages cannot form cycles either (12.4).
