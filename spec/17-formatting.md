# 17. Formatting

## 17.1 Canonical form

Every Vow source file has one canonical layout, produced by `vow fmt`. The formatter reprints the file from its syntax tree; it has no options. It changes only whitespace, line breaks, trailing commas, the order of imports (17.6), redundant semicolons and the order of effects in a `uses` list (8.2). It keeps every comment and every other token.

Formatting is idempotent: formatting a formatted file changes nothing. Formatting preserves meaning: the formatted file parses to the same tree apart from whitespace, trailing commas and the reorderings above.

## 17.2 Whitespace and indentation

- Indentation is four spaces per block level. Tabs in indentation become spaces.
- One space on each side of binary operators, `=`, `=>` and `->`; after `,` and `:`; and before `{` that opens a block.
- No space inside `()`, `[]`, or between a function name and its `(`; one space inside `{ }` when a block or struct literal stays on one line: `Point { x: 1, y: 2 }`. An empty block or literal is `{}`.
- No trailing whitespace. Lines end with `\n`. The file ends with exactly one newline.
- Unary operators touch their operand: `-x`, `!done`.
- Ranges have no spaces: `0..n`, `a..=b`.

## 17.3 Line width and breaking

The maximum line width is 100 columns. A construct that fits on one line within the width is printed on one line, with these exceptions that are always broken:

- a block containing more than one statement;
- the body of a function, method or test, unless it is empty;
- a struct, enum, interface or impl body;
- a `match` with more than one arm.

A construct that does not fit is broken at its outermost bracket first: arguments, parameters and literal elements each go on their own line, indented one level, with a trailing comma. Method chains that do not fit put each `.method(...)` on its own line, indented one level. Binary expressions that do not fit break after the operator. Contract clauses (`requires`, `ensures`) and `uses` lists that do not fit go on their own lines, indented one level, and the body's `{` then goes on its own line.

A `match` arm body that does not fit after `=>` is wrapped in a block.

## 17.4 Comments

Comments are attached to syntax nodes and move with them:

- A comment on its own line attaches to the next node at the same or deeper level, and is printed on its own line above it at that node's indentation.
- A comment at the end of a line attaches to the last node on that line and stays at the end of that line, separated by one space.
- A comment between a function's parameters stays attached to the parameter it precedes, and forces the parameter list onto separate lines.
- A comment before a closing `}` with no following node stays inside the block, after its last statement.

`///` documentation comments are printed immediately above their item, with no blank line between.

## 17.5 Blank lines

At most one blank line separates two statements or two items; more are reduced to one. Items at the top level are separated by exactly one blank line, except consecutive `import` declarations and consecutive single-line constants, which have none. A block never starts or ends with a blank line.

## 17.6 Imports

Imports are sorted into three groups separated by one blank line: standard library modules, then dependencies, then modules of the current package. Each group is sorted by path. Names inside `{ }` are sorted. Comments attached to an import move with it.

## 17.7 Trailing commas

A comma-separated list broken over several lines has a trailing comma after its last element. A list on one line has none. Struct, enum and match bodies follow the same rule, so every field, variant and arm on its own line ends with a comma, except that a match arm whose body is a block has none.

## 17.8 The fmt command

`vow fmt [paths]` formats every `.vow` file under the paths (default: the current directory), skipping directories named `target` and hidden directories, and rewrites files that change. `--check` changes nothing, lists files that would change, and exits with code 1 if any would. `--print` writes the result to standard output; with `-` it reads standard input (16.12).

## 17.9 Files with errors

A file that does not parse is not changed. `vow fmt` reports its syntax errors and exits with code 1; `vow fmt --print` writes the input unchanged to standard output, the errors to standard error, and exits with code 1. Other files in the same run are still formatted.

Type errors and other non-syntax errors do not prevent formatting.
