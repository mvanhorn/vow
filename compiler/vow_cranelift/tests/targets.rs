//! Every target of plan KTD7 compiles: the backend emits an object file
//! of the right format for each, from a program that uses each kind of
//! value (strings, lists, enums, boxes, closures) and checked arithmetic.

#[path = "../../vow_ir/tests/common/mod.rs"]
mod common;

const PROGRAM: &str = r#"
enum Tree {
    Leaf(Int),
    Node(Tree, Tree),
}

fn sum(t: Tree) -> Int {
    match t {
        Leaf(n) => n,
        Node(a, b) => sum(a) + sum(b),
    }
}

fn main() uses io {
    var xs = ["a", "b"]
    xs.push("c")
    let k = 10
    let add = fn(x: Int) -> Int => x + k
    print("{xs} {add(sum(Tree.Node(Tree.Leaf(1), Tree.Leaf(2))))} {7 / 2} {1.5}")
}
"#;

#[test]
fn every_target_emits_an_object() {
    let p = common::compile(PROGRAM);
    for t in vow_cranelift::TARGETS {
        for optimize in [false, true] {
            let o = vow_cranelift::Options {
                target: Some(t.to_string()),
                optimize,
            };
            let obj = vow_cranelift::compile(&p, &o).unwrap_or_else(|e| panic!("{t}: {e}"));
            let magic: &[u8] = if t.contains("linux") {
                b"\x7fELF"
            } else if t.contains("apple") {
                &[0xcf, 0xfa, 0xed, 0xfe]
            } else if t.starts_with("x86_64") {
                &[0x64, 0x86]
            } else {
                &[0x64, 0xaa]
            };
            assert!(
                obj.starts_with(magic),
                "{t}: unexpected object header {:x?}",
                &obj[..4]
            );
        }
    }
}

#[test]
fn unknown_target_is_an_error() {
    let p = common::compile("fn main() {\n}\n");
    let o = vow_cranelift::Options {
        target: Some("riscv64-unknown-none".into()),
        optimize: false,
    };
    assert!(vow_cranelift::compile(&p, &o).is_err());
}
