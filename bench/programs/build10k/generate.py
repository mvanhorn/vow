"""Generate matching fresh-build projects. --edited changes one function body."""

import argparse
from pathlib import Path

MODULES = 20
FUNCTIONS = 50
MASK = 65535


def write(path, lines):
    content = "\n".join(lines) + "\n"
    if not path.exists() or path.read_text(encoding="utf-8") != content:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")


def generate(root, lang, edited):
    vow = lang == "vow"
    rust = lang == "rust"
    go = lang == "go"
    suffix = {"vow": "vow", "go": "go", "rust": "rs", "zig": "zig"}[lang]
    directory = root / lang
    src = directory / "src" if rust else directory
    end = "" if vow or go else ";"
    if rust:
        write(
            directory / "Cargo.toml",
            ["[package]", 'name = "build10k"', 'version = "0.1.0"', 'edition = "2021"'],
        )
    if go:
        write(directory / "go.mod", ["module build10k", "go 1.20"])
    main = []
    if go:
        main.extend(["package main", 'import "fmt"'])
    if lang == "zig":
        main.append('extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;')

    def signature(name, public=False):
        if go:
            return f"func {name}(seed int64) int64 {{"
        prefix = "pub " if public else ""
        signature_tail = {
            "vow": "(seed: Int) -> Int",
            "rust": "(seed: i64) -> i64",
            "zig": "(seed: i64) i64",
        }[lang]
        return f"{prefix}fn {name}{signature_tail} {{"

    init = {
        "vow": "var x = seed",
        "rust": "let mut x = seed;",
        "go": "x := seed",
        "zig": "var x = seed;",
    }[lang]
    groups = []
    checksum = 1
    for group in range(MODULES):
        module = f"batch{group}"
        entry = f"run{group}" if go else "run"
        if vow:
            main.append(f"import {module}")
        elif rust:
            main.append(f"mod {module};")
        elif not go:
            main.append(f'const {module} = @import("{module}.zig");')
        groups.append(entry if go else module + ("::" if rust else ".") + entry)
        lines = ["package main"] if go else []
        calls = []
        for i in range(FUNCTIONS):
            index = group * FUNCTIONS + i
            name = f"step{index}"
            lines.extend([signature(name), "    " + init])
            for j in range(5):
                addend = 1 + (index * 17 + j * 13) % 251
                if edited and index == 0 and j == 0:
                    addend += 1
                lines.append(f"    x = (x * 3 + {addend}) & {MASK}{end}")
                checksum = (checksum * 3 + addend) & MASK
            lines.extend(["    return x" + end, "}"])
            calls.append(f"    x = {name}(x){end}")
        lines.extend(
            [
                signature(entry, public=True),
                "    " + init,
                *calls,
                "    return x" + end,
                "}",
            ]
        )
        write(src / f"{module}.{suffix}", lines)
    header, start, output = {
        "vow": ("fn main() uses io {", "var x: Int = 1", "print(x)"),
        "rust": ("fn main() {", "let mut x: i64 = 1;", 'println!("{x}");'),
        "go": ("func main() {", "var x int64 = 1", "fmt.Println(x)"),
        "zig": ("pub fn main() void {", "var x: i64 = 1;", '_ = printf("%lld\\n", x);'),
    }[lang]
    main.extend(
        [
            header,
            "    " + start,
            *(f"    x = {name}(x){end}" for name in groups),
            "    " + output,
            "}",
        ]
    )
    write(src / f"main.{suffix}", main)
    write(directory / "expected.txt", [str(checksum)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--edited", action="store_true")
    args = parser.parse_args()
    for language in ("vow", "rust", "go", "zig"):
        generate(args.output, language, args.edited)
