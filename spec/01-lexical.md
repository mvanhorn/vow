# 1. Lexical structure

## 1.1 Source text

A Vow source file is UTF-8 text with the extension `.vow`. A byte sequence that is not valid UTF-8 is rejected (E0101) at the first invalid byte. A leading byte order mark is ignored.

The compiler treats `\r\n` as `\n` everywhere, including inside string literals, so a file means the same thing on every operating system. A lone `\r` is rejected (E0101).

Tab characters are whitespace. They are allowed but `vow fmt` replaces indentation tabs with spaces (17.2).

## 1.2 Whitespace and newlines

Spaces and tabs separate tokens and are otherwise ignored.

A newline ends a statement. There are no required semicolons. A newline is not a statement end, and is treated as ordinary whitespace, when any of the following holds:

1. It appears inside an unclosed `(` or `[`. Newlines inside `{` remain significant, because braces delimit blocks.
2. The last token before it is a binary operator (4.3), an assignment operator, `,`, `.`, `(`, `[`, `{`, `=>`, `->`, `:`, `=`, or the keywords `uses`, `requires`, `ensures`, `where`, `else`.
3. The first token after it (skipping blank lines and comment-only lines) is `.`, `&&`, `||`, `=>`, `else`, `}` , `)` or `]`, or the keyword `requires`, `ensures`, `uses` or `where`.

A `;` may separate two statements on one line. A `;` at the end of a line is allowed and has no effect; `vow fmt` removes it.

Note: rule 3 allows method chains and boolean conditions to continue on the next line, the layout agents and `vow fmt` both produce:

```vow
let names = people
    .filter(fn(p) => p.age >= 18)
    .map(fn(p) => p.name)
```

A line that starts with `-` or `+` begins a new statement; to continue an arithmetic expression, end the previous line with the operator.

## 1.3 Comments

`//` starts a comment that runs to the end of the line. `///` starts a documentation comment, which attaches to the item, field, variant or parameter that follows it and is shown by `vow query` and the language server. There are no block comments; `/*` is rejected (E0110) with a fix that converts the block to line comments.

Comments are kept by the syntax tree and by `vow fmt` (17.4).

## 1.4 Identifiers

An identifier starts with an ASCII letter or `_` and continues with ASCII letters, digits and `_`. Identifiers are case sensitive. Non-ASCII letters are not allowed in identifiers (E0101); they are allowed in strings and comments.

Naming rules are part of the language, because they let the parser and agents tell names apart:

- Types, interfaces, enum variants and type parameters start with an uppercase letter: `Point`, `Show`, `Some`, `T` (E0201).
- Functions, methods, variables, parameters, fields and modules start with a lowercase letter or `_`.
- Constants are written in upper snake case: `MAX_RETRIES` (6.7).

`_` alone is the wildcard (5.3), not an identifier.

## 1.5 Keywords

Reserved keywords, which cannot be identifiers:

```text
any       as        break     const     continue  else      ensures
enum      extern    false     fn        for       if        impl
import    in        inout     interface let       loop      match
pub       requires  return    select    self      Self      struct
test      true      type      uses      var       where     while
```

`result` and `old` have a special meaning inside `ensures` clauses (9.2) and are ordinary identifiers elsewhere.

The following words are reserved for future use and are rejected as identifiers with a diagnostic naming the Vow equivalent where one exists (E0123): `async`, `await`, `class`, `def`, `func`, `function`, `let mut` (as a phrase), `mut`, `new`, `nil`, `null`, `ref`, `static`, `throw`, `throws`, `try`, `catch`, `undefined`, `yield`.

## 1.6 Integer literals

```text
int_lit   = dec | "0x" hex_digits | "0o" oct_digits | "0b" bin_digits
dec       = digit (digit | "_")*
```

Underscores may appear between digits and are ignored: `1_000_000`. A leading zero followed by more digits (`012`) is rejected (E0102) with a fix suggesting `0o12` or `12`.

An integer literal has type `Int` unless the expected type (2.15) is another integer type or a floating-point type, in which case it has that type. A literal whose value does not fit its type is rejected (E0102). A negative literal is the negation operator applied to a positive literal; `-9223372036854775808` is accepted as a special case because its positive part does not fit `Int`.

## 1.7 Float literals

```text
float_lit = dec "." dec exponent? | dec exponent
exponent  = ("e" | "E") ("+" | "-")? dec
```

`1.5`, `3.0`, `1e9` and `2.5e-3` are float literals. A digit is required on both sides of the point: `1.` and `.5` are rejected (E0110). A float literal has type `Float` unless the expected type is `Float32`.

`1.method()` is a method call on the integer `1`, because the token after the `.` is not a digit.

## 1.8 String literals

A string literal is enclosed in double quotes and has type `Str`. It may not contain a raw newline; a string that reaches the end of its line without a closing quote is rejected (E0104), and the rest of the file still parses.

Single quotes do not delimit strings or characters (E0103); the fix replaces them with double quotes.

### 1.8.1 Escapes

| Escape | Meaning |
| --- | --- |
| `\n` `\r` `\t` | newline, carriage return, tab |
| `\0` | the zero byte |
| `\\` `\"` | backslash, double quote |
| `\{` `\}` | literal braces |
| `\u{1F600}` | the Unicode scalar value with that hexadecimal code, 1 to 6 digits |

Any other escape, and a `\u{...}` that names a surrogate or a value above `10FFFF`, is rejected (E0105).

### 1.8.2 Interpolation

`{` inside a string literal starts an interpolation, which runs to the matching `}` and holds one expression:

```vow
let name = "vow"
print("hello {name}, {1 + 2} {[1, 2].len()}")
// prints: hello vow, 3 2
```

The expression may contain string literals, nested braces and further interpolations. Its value is converted with the `Show` interface (7.7) in its printed form (2.17), except that a `Str` value is inserted raw, without quotes. An empty interpolation `{}`, an unclosed `{`, and format specifiers such as `{x:>5}` or `{x:.2}` are rejected (E0106); the diagnostic names the method that does the same job (`pad_left`, `fixed`, 15.5).

A `}` that does not close an interpolation stands for itself. A literal `{` must be written `\{`.

### 1.8.3 Raw strings

`r"..."` is a raw string: no escapes and no interpolation, and it may span lines. To include `"`, add hashes: `r#"say "hi""#`, `r##"..."##`. The closing delimiter must match the number of hashes. An unterminated raw string is rejected (E0104).

### 1.8.4 Multi-line strings

A string that opens with `"""` followed by a newline is a multi-line string. It ends at a line whose only non-blank content is `"""`. The indentation of that closing line is removed from every content line; a content line indented less than the closing line is rejected (E0104). The newline before the closing `"""` is not part of the value. Escapes and interpolation work as in ordinary strings.

```vow
let doc = """
    {
      "name": "vow"
    }
    """
// doc is "{\n  \"name\": \"vow\"\n}"
```

Inside a multi-line string, a `{` that is followed by optional whitespace and then `"` starts a literal brace, not an interpolation, so JSON can be written without escaping. All other `{` start an interpolation.

## 1.9 Operators and punctuation

```text
+  -  *  /  %  &  |  ^  <<  >>  !  ==  !=  <  <=  >  >=  &&  ||
=  +=  -=  *=  /=  %=  &=  |=  ^=  <<=  >>=
.  ..  ..=  ,  :  ;  ?  @  =>  ->  (  )  [  ]  {  }
```

The lexer takes the longest operator that matches. `->` is the return-type arrow and the receive arrow in `select` (13.5); `=>` separates a pattern from its body and a closure's parameters from its expression body.

## 1.10 Habits from other languages

The lexer and parser recognize common constructs from other languages and reject them with a diagnostic that names the Vow form, so an agent can repair the code in one step:

| Written | Code | Vow form |
| --- | --- | --- |
| `'a'` | E0103 | `"a"` |
| `x++`, `--x` | E0120 | `x += 1`, `x -= 1` |
| `not x`, `and`, `or` | E0122 | `!x`, `&&`, `\|\|` |
| `null`, `nil`, `None` used as a type | E0123 | `T?` and `None` |
| `let mut x` | E0123 | `var x` |
| `x as Float` | E0123 | `x.to_float()` |
| `a < b < c` | E0121 | `a < b && b < c` |
| `Vec<Int>`, `List<Int>` | E0117 | `[Int]`, `List[Int]` |
| `&x`, `*p`, `&mut x` | E0118 | values and `inout` (3.4) |
| `\|x\| x + 1`, `x => x + 1`, `lambda x: ...` | E0126 | `fn(x) => x + 1` |

Each of these diagnostics carries a safe fix (16.7) when the rewrite is mechanical.
