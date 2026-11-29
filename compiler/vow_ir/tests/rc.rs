//! Reference counting: copies happen only where value semantics needs
//! them, and every program releases everything it allocated.

mod common;

use common::{run, stdout};

#[test]
fn building_a_list_by_push_in_a_loop_copies_nothing() {
    let o = run(r#"
fn main() uses io {
    var xs: [Int] = []
    var i = 0
    while i < 1000 {
        xs.push(i)
        i += 1
    }
    print(xs.len())
}
"#);
    assert_eq!(stdout(&o), "1000\n");
    assert_eq!(o.copies, 0);
    assert_eq!(o.live_cells, 0);
}

#[test]
fn mutating_a_copy_leaves_the_original_and_copies_once() {
    let o = run(r#"
fn main() uses io {
    let a = [1, 2, 3]
    var b = a
    b.push(4)
    b.push(5)
    b[0] = 9
    print(a)
    print(b)
}
"#);
    assert_eq!(stdout(&o), "[1, 2, 3]\n[9, 2, 3, 4, 5]\n");
    assert_eq!(o.copies, 1);
    assert_eq!(o.live_cells, 0);
}

#[test]
fn inout_parameters_mutate_in_place() {
    let o = run(r#"
fn fill(inout xs: [Int], n: Int) {
    var i = 0
    while i < n {
        xs.push(i)
        i += 1
    }
}

fn main() uses io {
    var xs: [Int] = []
    fill(inout xs, 100)
    print(xs.len())
}
"#);
    assert_eq!(stdout(&o), "100\n");
    assert_eq!(o.copies, 0);
    assert_eq!(o.live_cells, 0);
}

#[test]
fn structs_enums_closures_and_maps_release_everything() {
    let o = run(r#"
struct Node {
    name: Str,
    kids: [Node],
}

enum Tree {
    Leaf(Int),
    Branch(Tree, Tree),
}

fn sum(t: Tree) -> Int {
    match t {
        Leaf(n) => n,
        Branch(a, b) => sum(a) + sum(b),
    }
}

fn main() uses io {
    let n = Node { name: "root", kids: [Node { name: "kid", kids: [] }] }
    print(n.kids.len())
    let t = Branch(Leaf(1), Branch(Leaf(2), Leaf(3)))
    print(sum(t))
    let suffix = "!"
    let f = fn(s: Str) => s + suffix
    print(f("hi"))
    var m: Map[Str, [Int]] = Map.default()
    m.insert("a", [1])
    m["a"] = [1, 2]
    print(m)
    let s = Set.of([3, 1, 3])
    print(s)
    for (k, v) in m.entries() {
        print("{k}={v}")
    }
}
"#);
    assert_eq!(
        stdout(&o),
        "1\n6\nhi!\n{\"a\": [1, 2]}\nSet{3, 1}\na=[1, 2]\n"
    );
    assert_eq!(o.live_cells, 0);
}

#[test]
fn a_shared_list_is_copied_before_an_element_changes() {
    let o = run(r#"
fn bump(xs: [Int]) -> [Int] {
    var ys = xs
    ys[0] += 1
    ys
}

fn main() uses io {
    let a = [1, 2]
    let b = bump(a)
    print(a)
    print(b)
}
"#);
    assert_eq!(stdout(&o), "[1, 2]\n[2, 2]\n");
    assert_eq!(o.copies, 1);
    assert_eq!(o.live_cells, 0);
}

#[test]
fn recursive_reads_borrow_children_and_preserve_the_owned_function_value() {
    use vow_ir::interp::Interp;
    use vow_ir::ir::{ParamMode, StmtKind};

    let p = common::compile(
        r#"
enum Tree { Leaf(Int), Branch(Tree, Tree) }

fn sum(t: Tree) -> Int {
    match t {
        Leaf(n) => n,
        Branch(a, b) => sum(a) + sum(b),
    }
}
fn apply(f: fn(Tree) -> Int, t: Tree) -> Int { f(t) }
fn main() uses io {
    let shared = Branch(Leaf(1), Leaf(2))
    let root = Branch(shared, shared)
    print(apply(sum, root))
    print(sum(shared))
}
"#,
    );
    let worker = p
        .funcs
        .iter()
        .find(|f| f.name == "sum" && f.params[0].1 == ParamMode::Borrowed)
        .expect("borrowed recursive traversal");
    assert!(worker
        .blocks
        .iter()
        .flat_map(|b| &b.stmts)
        .all(|s| { !matches!(s.kind, StmtKind::Dup(_) | StmtKind::Drop(_)) }));
    let result = Interp::new(&p).run_main().unwrap();
    assert_eq!(stdout(&result), "6\n3\n");
    assert_eq!(result.live_cells, 0);
}

#[test]
fn writing_bytes_preserves_unique_ownership_for_later_mutation() {
    let o = run(r#"
import io
fn main() uses io {
    var bytes: [Byte] = [255]
    io.write_bytes(bytes)
    bytes.push(0)
    io.write_bytes(bytes)
}
"#);
    assert_eq!(o.stdout, [255, 255, 0]);
    assert_eq!(o.copies, 0);
    assert_eq!(o.live_cells, 0);
}
