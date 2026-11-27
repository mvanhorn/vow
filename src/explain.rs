//! Long-form explanations for diagnostic codes.

pub fn explain(code: &str) -> Option<String> {
    let code = code.to_uppercase();
    if code == "LIST" {
        let mut out = String::new();
        for (c, title, _) in CODES {
            out.push_str(&format!("{c}  {title}\n"));
        }
        return Some(out);
    }
    CODES.iter().find(|(c, _, _)| *c == code).map(|(c, t, body)| format!("{c}: {t}\n\n{}", body.trim()))
}

const CODES: &[(&str, &str, &str)] = &[
    ("E0101", "unexpected character", "The lexer found a character that is not part of Vow's syntax, such as `@`, `$`, or a stray backtick.

Remove it. Strings go in double quotes; comments start with `//`."),
    ("E0102", "integer literal out of range", "Int is a 64-bit signed integer. Literals must lie between -9223372036854775808 and 9223372036854775807.

Use a Float if you need a larger magnitude."),
    ("E0103", "single quotes", "Vow has no character type and no single-quoted strings. Write `\"a\"` instead of `'a'`.

Characters are one-character strings: `\"abc\".chars()` returns `[\"a\", \"b\", \"c\"]`."),
    ("E0104", "unterminated string", "A string literal reached the end of the line or file without a closing `\"`. Strings cannot span lines; use `\\n`."),
    ("E0105", "invalid unicode escape", "Unicode escapes are written `\\u{1F600}`: one to six hex digits inside braces, naming a valid code point."),
    ("E0106", "bad string interpolation", "`{` inside a string starts interpolation: `\"total: {n + 1}\"`. The braces must hold exactly one expression and be closed.

For a literal brace write `\\{`. Example: `\"\\{\\\"key\\\": 1}\"` is the text `{\"key\": 1}`."),
    ("E0110", "unexpected token", "The parser expected one thing and found another. The message names both.

Common causes: a missing `)` or `}`, a missing comma between fields or arguments, or syntax from another language."),
    ("E0111", "top-level variable", "Only `fn`, `struct`, `enum`, `interface`, `impl`, `const`, `test`, and `import` may appear at the top level.

Use `const NAME: Type = value` for a constant, or move the variable into a function."),
    ("E0112", "`self` not first", "In a method, `self` (or `inout self`) must be the first parameter: `fn push(inout self, x: Int)`."),
    ("E0113", "parameter without a type", "Every function parameter needs a type: `fn add(a: Int, b: Int) -> Int`. Only closure parameters may omit types."),
    ("E0114", "return type syntax", "Return types follow `->`: `fn f() -> Int`. A function with no `->` returns `()`."),
    ("E0115", "variant fields use parentheses", "Enum variants carry positional fields in parentheses: `enum Shape { Circle(Float), Rect(Float, Float) }`."),
    ("E0116", "map type syntax", "Map types are written `Map[Str, Int]`. Map literals are `{\"a\": 1}`; the empty map is `{}` with a type annotation."),
    ("E0117", "generics use square brackets", "Vow writes type arguments in square brackets: `List[Int]`, `Map[Str, Int]`, `fn id[T](x: T) -> T`. Angle brackets are only comparison operators."),
    ("E0118", "no references or pointers", "Vow has no `&`, `*`, or lifetimes. Values are passed by value (cheaply, by reference count under the hood).

To let a function modify an argument, declare the parameter `inout` and pass `inout x` at the call site."),
    ("E0119", "unclosed block", "A `{` was opened and never closed. The label points at the opening brace."),
    ("E0120", "no `++` or `--`", "Write `x += 1` or `x -= 1`."),
    ("E0121", "chained comparison", "`a < b < c` is not allowed. Write `a < b && b < c`."),
    ("E0122", "`not` / `!`", "Logical not is `!x`. Logical and/or are `&&` and `||`."),
    ("E0123", "keyword from another language", "The message names a construct Vow does not have (for example `null`, `nil`, `class`, `let mut`). Each has a Vow equivalent: `None`, `struct`, `var`."),
    ("E0124", "map literal needs `:`", "Map literal entries are `key: value`: `{\"a\": 1, \"b\": 2}`."),
    ("E0125", "match arm needs `=>`", "Each match arm is `pattern => expression`, separated by commas."),
    ("E0126", "closure syntax", "Closures are `fn(x) => x + 1`, or with a block: `fn(x: Int) -> Int { x + 1 }`."),
    ("E0201", "type names are capitalized", "Types, variants and interfaces start with an uppercase letter; values and functions start lowercase."),
    ("E0202", "duplicate definition", "Two items in the same module have the same name. Rename or remove one."),
    ("E0203", "private field", "A field without `pub` can only be read inside the module that defines the struct. Add `pub` to the field or use a public method."),
    ("E0204", "`Self` outside impl", "`Self` names the implementing type and only exists inside `impl` and `interface` blocks."),
    ("E0205", "type parameter with arguments", "A generic parameter like `T` cannot take arguments (`T[Int]` is invalid). Vow has no higher-kinded types."),
    ("E0206", "unknown module in path", "The first segment of a qualified name is not an imported module. Add `import name` at the top of the file."),
    ("E0207", "interface used as a type", "Interfaces are bounds, not types. Write `fn f[T: Show](x: T)` instead of `fn f(x: Show)`."),
    ("E0208", "unknown type", "No type with this name is in scope. Check spelling, or import the module that defines it and qualify it: `json.Value`."),
    ("E0209", "bound is not an interface", "Only interfaces can appear after `:` in a generic parameter list."),
    ("E0210", "duplicate field", "A struct or struct pattern names the same field twice."),
    ("E0211", "empty enum", "An enum needs at least one variant. For a type with no values use `Never`-returning functions instead."),
    ("E0212", "infinitely sized struct", "A struct cannot contain itself directly. Use an enum (enums are boxed when recursive) or a list: `children: [Node]`."),
    ("E0213", "duplicate parameter", "Two parameters of the same function share a name."),
    ("E0214", "`self` outside impl", "Only methods inside `impl` or `interface` blocks take `self`."),
    ("E0215", "bad impl header", "Write `impl Type { ... }` for inherent methods or `impl Interface for Type { ... }` to implement an interface."),
    ("E0216", "duplicate method", "A method is defined twice in the same impl block."),
    ("E0217", "missing interface method", "An `impl Interface for Type` must define every method the interface declares. The message names the missing one."),
    ("E0218", "method signature mismatch", "A method in `impl Interface for Type` must have the same parameters, return type and effects as the interface declares."),
    ("E0219", "extra interface method", "The impl defines a method the interface does not declare. Move it to a plain `impl Type` block."),
    ("E0221", "`main` parameters", "`main` takes no parameters. Read command-line arguments with `env.args()` (requires `import env` and `uses env`)."),
    ("E0222", "ambiguous variant", "Several enums in scope have a variant with this name. Qualify it: `Color.Red`."),
    ("E0223", "unknown variant", "The enum has no variant with this name. The fix, when present, suggests the closest one."),
    ("E0224", "`self` in a non-method", "`self` is only available inside methods that declare a `self` parameter."),
    ("E0225", "type used as a value", "A type name appeared where a value was expected. To construct a struct write `Point { x: 1, y: 2 }`; to call an associated function write `Stack.new()`."),
    ("E0226", "module used as a value", "A module name is not a value. Refer to an item inside it: `json.parse(text)`."),
    ("E0227", "unknown name", "No variable, function, constant or variant with this name is in scope.

If it is a module, add `import name`. If it is a typo, the fix suggests the closest name. Length is a method: `xs.len()`."),
    ("E0228", "wrong number of type arguments", "A generic type was given the wrong number of type arguments, for example `Map[Str]`."),
    ("E0229", "module has no such item", "The module exists but does not export this name (or the item is not `pub`). Run `vow api <module>` to list what it provides."),
    ("E0230", "method called without receiver", "A method was called as a plain function. Call it on a value: `xs.len()`, not `List.len()`."),
    ("E0231", "no associated function", "The type has no associated function or variant with this name. Run `vow api` to see what exists."),
    ("E0301", "mismatched types", "An expression has a different type than the context requires. The message shows both.

Vow never converts implicitly. Convert with `.to_str()`, `.to_float()`, `.to_int()`, or `Str.parse_int()` (which returns an optional)."),
    ("E0302", "wrong number of arguments", "A call passed more or fewer arguments than the function declares."),
    ("E0303", "cannot negate", "Unary `-` only applies to Int and Float."),
    ("E0304", "cannot compare", "`==`, `<` and friends need both sides to have the same type, and that type must implement Eq (or Ord for ordering)."),
    ("E0305", "missing return", "A function with a return type can reach the end of its body without producing a value. Add a final expression or a `return`."),
    ("E0306", "ignored Result", "A call returned a `Result` and the value was dropped. Errors must be handled.

Propagate with `?`, handle with `match`, or discard deliberately with `let _ = call()`. `vow fix` never silences this."),
    ("E0307", "missing interface implementation", "A generic call needs a type to implement an interface (Eq, Ord, Hash, Show, or your own) and it does not.

Implement it with `impl Eq for MyType { ... }`. Structs and enums get structural Eq, Ord, Hash and Show automatically only when all their fields do."),
    ("E0308", "cannot infer type", "The checker could not work out a type, usually for an empty collection. Annotate: `let xs: [Int] = []`."),
    ("E0309", "`?` in the wrong function", "`?` returns early on `Err` or `None`. It only works inside a function whose return type is a `Result` (for `Result` operands) or an optional (for optional operands).

In `main`, handle the error with `match` instead."),
    ("E0310", "unused result of a pure call", "A call returns a value that is thrown away, and the call has no other effect: it performs no effects and modifies nothing. So the statement does nothing, which is almost always a bug, typically from expecting a method like `trim` or `sorted` to change its receiver.\n\nUse the result (`s = s.trim()`, `xs = xs.sorted()`, or the in-place `xs.sort()`), or discard it deliberately with `let _ = f()`."),
    ("E0311", "uninitialized variable", "Every `let` and `var` must have an initial value."),
    ("E0312", "`break` / `continue` outside a loop", "`break` and `continue` only work inside `for`, `while` and `loop`."),
    ("E0313", "not iterable", "`for` iterates over lists, sets, maps (yielding `(key, value)`), strings (yielding one-character strings), and ranges `a..b`."),
    ("E0314", "unknown field", "The struct has no field with this name. The fix suggests the closest field."),
    ("E0315", "not a function", "A value that is not a function was called."),
    ("E0316", "unknown method", "The type has no method with this name. Common names from other languages are mapped: `append`/`add` -> `push`, `length`/`size` -> `len`. Run `vow api` to list methods."),
    ("E0317", "wrong argument label", "A labeled argument `name: value` does not match the parameter name at that position."),
    ("E0318", "bad index", "Indexing takes one index: `xs[i]`, `m[key]`, or a range `xs[1..3]`."),
    ("E0319", "enum used as a struct", "An enum cannot be built with struct-literal syntax. Construct one of its variants: `Shape.Circle(1.0)`."),
    ("E0320", "missing struct fields", "A struct literal must give every field a value."),
    ("E0401", "unknown effect", "Effects are `io`, `fs`, `net`, `env`, `time`, `rand`, `proc` and `ffi`."),
    ("E0402", "misplaced `uses *`", "`uses *` marks a function-typed parameter whose effects pass through to the caller: `fn twice(f: fn() uses *)`. It cannot be used on a function's own signature."),
    ("E0403", "extern needs `ffi`", "User code that declares `extern` functions must declare `uses ffi`, so callers can see that foreign code runs."),
    ("E0404", "undeclared effect", "A function performs an effect (directly or through a call) without declaring it. Add `uses io` (or the named effects) to its signature.

This is a suggestion, not an automatic fix: widening what a function may do is a design decision, so `vow fix` leaves it to you."),
    ("E0405", "effect in a constant", "Constants are evaluated without effects. Compute the value in a function instead."),
    ("E0406", "impure contract", "`requires` and `ensures` clauses must be pure expressions: no io, no mutation of outside state."),
    ("E0407", "misuse of an effect-forwarding parameter", "A `uses *` parameter can only be called or passed to another `uses *` parameter. It cannot be stored or returned, because its effects would escape."),
    ("E0501", "refutable pattern in `let`", "A `let` pattern must always match. Use `match` or `if let` for patterns that might fail, such as `Some(x)`."),
    ("E0502", "integer pattern on non-Int", "Integer literal patterns only match Int values."),
    ("E0503", "bindings in `|` patterns", "Alternatives joined with `|` cannot bind variables. Split them into separate arms."),
    ("E0504", "wrong number of variant fields", "A variant pattern must list exactly as many sub-patterns as the variant has fields. Use `_` for the ones you ignore."),
    ("E0505", "incomplete struct pattern", "A struct pattern must mention every field, or end with `..` to ignore the rest."),
    ("E0506", "non-exhaustive match", "A `match` must handle every possible value. The message names one value that is not covered.

Add an arm for it, or a final `_ => ...` arm. The suggested fix inserts a placeholder arm that panics, which you should replace."),
    ("E0601", "assignment to immutable variable", "`let` bindings cannot change. Declare the variable with `var`; the fix does this for you."),
    ("E0602", "invalid assignment target", "Only `var` locals, their fields and their elements can be assigned (`p.x = 1`, `xs[0] = 2`)."),
    ("E0603", "missing `inout` at call site", "The parameter is `inout`, so the call must say `inout x` to make the mutation visible to readers."),
    ("E0604", "closure mutates a captured variable", "Closures capture values, not variables. Mutating a capture would silently do nothing outside, so it is rejected. Return the new value from the closure, or use a loop."),
    ("E0605", "overlapping `inout` arguments", "The same variable (or two parts of it) was passed `inout` twice in one call. Each `inout` argument must be a distinct variable."),
    ("E0801", "effect not allowed by vow.toml", "The package's `vow.toml` lists the effects code may use, and this function declares one outside that list. Either remove the effect or add it to `effects = [...]` in vow.toml."),
    ("E0802", "unknown effect in vow.toml", "vow.toml names an effect that does not exist. Valid effects: io, fs, net, env, time, rand, proc, ffi."),
    ("E0803", "module not found", "`import a.b` looks for `a/b.vow` next to the entry file, then for a standard library module. The fix suggests the closest standard module."),
    ("E0804", "self import", "A module cannot import itself."),
    ("E0805", "import cycle", "Modules import each other in a cycle. Move the shared items into a third module that both import."),
    ("W0001", "unreachable code", "Code after `return`, `break`, `continue` or `panic` never runs."),
    ("W0002", "interpolating unit", "`\"{x}\"` where `x` is `()` prints `()`. You probably called a function that prints instead of returning a string."),
    ("W0003", "unreachable match arm", "Earlier arms already match everything this arm matches, so it never runs. Remove it or reorder the arms."),
    ("W0004", "duplicate import", "The same module is imported twice. Remove one import."),
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_emitted_code_is_explained() {
        let mut missing = Vec::new();
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let text = std::fs::read_to_string(f.unwrap().path()).unwrap();
            let b = text.as_bytes();
            for i in 0..b.len().saturating_sub(6) {
                if b[i] == b'"' && (b[i + 1] == b'E' || b[i + 1] == b'W') && b[i + 2..i + 6].iter().all(u8::is_ascii_digit) && b[i + 6] == b'"' {
                    let code = &text[i + 1..i + 6];
                    if super::explain(code).is_none() && !missing.contains(&code.to_string()) {
                        missing.push(code.to_string());
                    }
                }
            }
        }
        assert!(missing.is_empty(), "codes without an explanation: {missing:?}");
    }
}
