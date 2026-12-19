//! The Vow IR: monomorphic, block-structured, with explicit ownership.
//!
//! Every local holds one value of a monomorphic type. Statements read their
//! operands either by copy (the value stays in the local and, once the RC pass
//! has run, was duplicated) or by move (the local is left uninitialized).
//! Lowering writes every read as a copy; the RC pass in [`crate::rc`] turns
//! last uses into moves and inserts the `Dup` and `Drop` statements that make
//! reference counts exact. Backends and the interpreter run the IR after that
//! pass.

use std::collections::HashMap;
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct TyId(pub u32);
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct FuncId(pub u32);
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct LocalId(pub u32);
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct BlockId(pub u32);

/// A monomorphic type. Interned in [`Types`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Type {
    Unit,
    Bool,
    Int {
        bits: u8,
        signed: bool,
    },
    Float {
        bits: u8,
    },
    /// The type of expressions that never finish; no value exists.
    Never,
    /// A string: a reference-counted byte buffer and a window into it.
    Str,
    /// A growing string buffer, uniquely owned.
    StrBuilder,
    /// A list: a reference-counted element buffer and a window into it.
    List(TyId),
    /// A struct, tuple or other product. `name` is empty for tuples.
    Struct {
        name: String,
        fields: Vec<(String, TyId)>,
    },
    /// A tagged union.
    Enum {
        name: String,
        variants: Vec<(String, Vec<TyId>)>,
    },
    /// A function value: code pointer and captured environment.
    Fn {
        params: Vec<(TyId, bool)>,
        ret: TyId,
    },
    /// A reference-counted cell holding one value of the type.
    Box(TyId),
    /// A cell whose payload type is known only to the code that made it.
    /// Null is a valid value. Counting goes through the cell's descriptor.
    AnyBox,
    /// A bare code address.
    CodePtr,
}

#[derive(Default, Clone, Debug)]
pub struct Types {
    pub list: Vec<Type>,
    map: HashMap<Type, TyId>,
}

impl Types {
    pub fn intern(&mut self, t: Type) -> TyId {
        if let Some(id) = self.map.get(&t) {
            return *id;
        }
        let id = TyId(self.list.len() as u32);
        self.list.push(t.clone());
        self.map.insert(t, id);
        id
    }

    /// A struct type may refer to itself through boxes, so it is created
    /// first and filled in later.
    pub fn reserve(&mut self) -> TyId {
        let id = TyId(self.list.len() as u32);
        self.list.push(Type::Never);
        id
    }

    pub fn fill(&mut self, id: TyId, t: Type) {
        self.list[id.0 as usize] = t.clone();
        self.map.entry(t).or_insert(id);
    }

    pub fn get(&self, id: TyId) -> &Type {
        &self.list[id.0 as usize]
    }

    /// Whether values of the type hold reference-counted cells, so copying
    /// one needs `Dup` and dropping it `Drop`.
    pub fn managed(&self, id: TyId) -> bool {
        self.managed_inner(id, &mut Vec::new())
    }

    fn managed_inner(&self, id: TyId, seen: &mut Vec<TyId>) -> bool {
        if seen.contains(&id) {
            return false;
        }
        seen.push(id);
        let r = match self.get(id) {
            Type::Unit
            | Type::Bool
            | Type::Int { .. }
            | Type::Float { .. }
            | Type::Never
            | Type::CodePtr => false,
            Type::Str
            | Type::StrBuilder
            | Type::List(_)
            | Type::Fn { .. }
            | Type::Box(_)
            | Type::AnyBox => true,
            Type::Struct { fields, .. } => {
                let fs: Vec<TyId> = fields.iter().map(|f| f.1).collect();
                fs.iter().any(|f| self.managed_inner(*f, seen))
            }
            Type::Enum { variants, .. } => {
                let fs: Vec<TyId> = variants.iter().flat_map(|v| v.1.clone()).collect();
                fs.iter().any(|f| self.managed_inner(*f, seen))
            }
        };
        seen.pop();
        r
    }

    pub fn is_never(&self, id: TyId) -> bool {
        matches!(self.get(id), Type::Never)
    }

    pub fn is_unit(&self, id: TyId) -> bool {
        matches!(self.get(id), Type::Unit)
    }

    pub fn name(&self, id: TyId) -> String {
        match self.get(id) {
            Type::Unit => "()".into(),
            Type::Bool => "Bool".into(),
            Type::Int { bits, signed } => format!("{}{bits}", if *signed { "i" } else { "u" }),
            Type::Float { bits } => format!("f{bits}"),
            Type::Never => "Never".into(),
            Type::Str => "Str".into(),
            Type::StrBuilder => "StrBuilder".into(),
            Type::List(t) => format!("[{}]", self.name(*t)),
            Type::Struct { name, fields } if name.is_empty() => format!(
                "({})",
                fields
                    .iter()
                    .map(|f| self.name(f.1))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Type::Struct { name, .. } | Type::Enum { name, .. } => name.clone(),
            Type::Fn { .. } => "fn".into(),
            Type::Box(t) => format!("Box[{}]", self.name(*t)),
            Type::AnyBox => "AnyBox".into(),
            Type::CodePtr => "CodePtr".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    Unit,
    Bool(bool),
    Int(i128),
    Float(f64),
    /// An index into [`Program::strings`].
    Str(u32),
    /// The address of a function's code.
    Code(FuncId),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Operand {
    Copy(LocalId),
    Move(LocalId),
    Const(Const, TyId),
}

impl Operand {
    pub fn local(&self) -> Option<LocalId> {
        match self {
            Operand::Copy(l) | Operand::Move(l) => Some(*l),
            Operand::Const(..) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proj {
    /// Field of a struct or tuple.
    Field(u32),
    /// Field of an enum variant; the value must hold that variant.
    VariantField(u32, u32),
    /// The payload of a box. Writes need the box to be unique.
    Deref,
}

/// A location: a local and a path into it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub local: LocalId,
    pub proj: Vec<Proj>,
}

impl Place {
    pub fn local(l: LocalId) -> Place {
        Place {
            local: l,
            proj: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    /// Checked arithmetic: panics on overflow or division by zero.
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    /// Wrapping arithmetic.
    WAdd,
    WSub,
    WMul,
    Shl,
    Shr,
    And,
    Or,
    Xor,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    /// Checked negation.
    Neg,
    Not,
}

/// Built-in operations the backends implement directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Intrinsic {
    // Strings. Borrowed operands unless noted.
    StrLen,
    /// (s, i) -> UInt8
    StrByte,
    StrHash,
    /// (s, start, end) -> Str sharing the buffer
    StrSlice,
    StrEq,
    /// (a, b) -> Int: -1, 0, 1 by bytes
    StrCmp,
    /// ([UInt8] owned) -> Str, bytes taken as they are
    StrFromBytes,
    /// (s) -> [UInt8]
    StrBytes,
    /// (s, upper) -> Str: Unicode case mapping
    StrCase,
    /// (s, class) -> Bool: every character is in the class (see
    /// [`crate::fmt::char_class`]); false for the empty string
    StrClass,
    // Builders.
    SbNew,
    /// (inout sb, s)
    SbPushStr,
    /// (inout sb, byte)
    SbPushByte,
    /// (inout sb, integer bits, unsigned) appends decimal digits.
    SbPushInt,
    SbLen,
    /// (sb owned) -> Str
    SbFinish,
    // Lists. T is the element type.
    /// (capacity) -> [T]
    ListNew,
    ListLen,
    /// Try a checked i64 prefix sum. On failure leave the accumulator unchanged.
    TryListSum,
    /// (xs, i) -> T, bounds checked
    ListGet,
    /// (inout xs, i, v)
    ListSet,
    /// (inout xs, v)
    ListPush,
    /// (inout xs) -> T; the list must not be empty
    ListPop,
    /// (xs, start, end) -> [T] sharing the buffer
    ListSlice,
    /// (inout xs, i, v)
    ListInsert,
    /// (inout xs, i) -> T
    ListRemove,
    /// (inout xs, n)
    ListTruncate,
    /// (inout xs, i, j)
    ListSwap,
    /// Natural order for a list of built-in integers.
    ListSortInteger(vow_types::builtins::IntKind),
    /// (inout b): makes the box unique by copying it when shared
    BoxUnique,
    /// (v owned) -> Box[T]
    BoxNew,
    /// (b) -> T (a copy of the payload)
    BoxGet,
    /// Reinterprets a box or code pointer: (x) -> y, same bits
    Cast,
    // Numbers.
    /// (integer bits, unsigned) -> decimal Str
    IntToStr,
    /// (borrowed prefix, integer bits, unsigned) -> concatenated decimal Str
    StrAppendInt,
    /// (f) -> Str: shortest round-trip form
    FloatBits,
    FloatToStr,
    /// (f, digits) -> Str with that many digits after the point
    FloatFixed,
    /// (s) -> Float, NaN when unparsable; (s) -> Bool for the check
    StrToFloat,
    StrIsFloat,
    /// Integer or float conversion, checked when narrowing: (x) -> y
    Convert,
    /// Wrapping integer conversion
    Wrap,
    /// Float math: (x) -> f, by name in the call
    FloatMath(FloatFn),
    // System.
    /// (fd, s): writes the string to standard output or error
    Write,
    /// Writes the borrowed byte list to the specified file descriptor.
    WriteBytes,
    /// () -> Str: all of standard input
    ReadStdin,
    ReadStdinLine,
    EnvArgCount,
    EnvArg,
    FsText,
    FsBytes,
    /// (msg owned) -> Never
    Panic,
    /// (code) -> Never
    Exit,
    /// () -> Int: live cells, for tests of the leak checker
    LiveCells,
}

/// Each native entry point sorts one element type, so other widths can be
/// discarded by the linker.
pub fn integer_sort_symbol(kind: vow_types::builtins::IntKind) -> &'static str {
    match (kind.bits, kind.signed) {
        (8, true) => "vow_list_sort_i8",
        (16, true) => "vow_list_sort_i16",
        (32, true) => "vow_list_sort_i32",
        (64, true) => "vow_list_sort_i64",
        (8, false) => "vow_list_sort_u8",
        (16, false) => "vow_list_sort_u16",
        (32, false) => "vow_list_sort_u32",
        (64, false) => "vow_list_sort_u64",
        _ => unreachable!("unsupported integer width"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FloatFn {
    Sqrt,
    Floor,
    Ceil,
    Round,
    Trunc,
    Abs,
    Exp,
    Ln,
    Log10,
    Log2,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Pow,
    Atan2,
}

impl FloatFn {
    /// The index `vow_float_math` takes for a function.
    pub fn runtime_index(self) -> u32 {
        use FloatFn::*;
        match self {
            Sqrt => 0,
            Floor => 1,
            Ceil => 2,
            Round => 3,
            Trunc => 4,
            Abs => 5,
            Exp => 6,
            Ln => 7,
            Log10 => 8,
            Log2 => 9,
            Sin => 10,
            Cos => 11,
            Tan => 12,
            Asin => 13,
            Acos => 14,
            Atan => 15,
            Pow => 16,
            Atan2 => 17,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Callee {
    Func(FuncId),
    /// A function value: its code is called with its environment first.
    Value(Operand),
    Intrinsic(Intrinsic),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// Passed by value: the callee owns it.
    Val(Operand),
    /// Read only for the call; the callee neither keeps nor drops it.
    Borrow(Operand),
    /// Passed by address: the callee may change it.
    Inout(Place),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Rvalue {
    Use(Operand),
    /// A copy of the value at a place (borrowing its root).
    Read(Place),
    BinOp(BinOp, Operand, Operand),
    UnOp(UnOp, Operand),
    /// A struct or tuple of the result type.
    Struct(Vec<Operand>),
    /// An enum value: variant index and fields.
    Variant(u32, Vec<Operand>),
    /// The variant index of an enum value at a place.
    Tag(Place),
    /// A function value: code and captures, boxed as its environment.
    Closure(FuncId, Vec<Operand>),
    Call(Callee, Vec<Arg>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    /// Stores a value into a place. For a whole local the old value must be
    /// uninitialized or already dropped; a projected place's old value is
    /// dropped by a `DropPlace` the RC pass inserts.
    Assign(Place, Rvalue),
    /// Evaluates for effect; the result is dropped.
    Eval(Rvalue),
    Dup(LocalId),
    Drop(LocalId),
    /// Drops the value at a projected place, leaving it uninitialized.
    DropPlace(Place),
    /// Marks a local as holding no value, without dropping it (after a
    /// value was moved out of it field by field).
    Forget(LocalId),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    /// An index into [`Program::locs`]; 0 is "no location".
    pub loc: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Terminator {
    Goto(BlockId),
    If(Operand, BlockId, BlockId),
    /// Jumps on an integer or tag value.
    Switch(Operand, Vec<(i128, BlockId)>, BlockId),
    Return(Operand),
    Unreachable,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub term: Terminator,
    pub term_loc: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamMode {
    /// The callee owns the value and drops it.
    Owned,
    /// The callee only reads it.
    Borrowed,
    /// Passed by address.
    Inout,
}

#[derive(Clone, Debug)]
pub struct LocalDecl {
    pub ty: TyId,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Func {
    pub name: String,
    /// Shown in crash traces; standard library frames are hidden.
    pub user: bool,
    pub locals: Vec<LocalDecl>,
    pub params: Vec<(LocalId, ParamMode)>,
    pub ret: TyId,
    pub blocks: Vec<Block>,
    /// A closure body or function-value wrapper: its first parameter is the
    /// environment.
    pub env: bool,
}

impl Func {
    pub fn local_ty(&self, l: LocalId) -> TyId {
        self.locals[l.0 as usize].ty
    }
}

/// A source position for crash traces.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Loc {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub func: String,
}

#[derive(Default, Clone, Debug)]
pub struct Program {
    /// Directory that owns the relative source paths in locs.
    pub source_root: std::path::PathBuf,
    pub types: Types,
    pub funcs: Vec<Func>,
    pub strings: Vec<Vec<u8>>,
    pub locs: Vec<Loc>,
    pub main: Option<FuncId>,
    /// `main` returns a `Result` whose error is printed on failure.
    pub main_result: bool,
    /// For `vow test`: each test's name and entry function.
    pub tests: Vec<(String, FuncId)>,
}

impl Program {
    pub fn func(&self, f: FuncId) -> &Func {
        &self.funcs[f.0 as usize]
    }
}

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, func) in self.funcs.iter().enumerate() {
            writeln!(f, "fn #{i} {}(", func.name)?;
            for (p, m) in &func.params {
                writeln!(
                    f,
                    "    _{}: {} {:?}",
                    p.0,
                    self.types.name(func.local_ty(*p)),
                    m
                )?;
            }
            writeln!(f, ") -> {} {{", self.types.name(func.ret))?;
            for (li, l) in func.locals.iter().enumerate() {
                writeln!(f, "    let _{li}: {} // {}", self.types.name(l.ty), l.name)?;
            }
            for (bi, b) in func.blocks.iter().enumerate() {
                writeln!(f, "  bb{bi}:")?;
                for s in &b.stmts {
                    writeln!(f, "    {:?}", s.kind)?;
                }
                writeln!(f, "    {:?}", b.term)?;
            }
            writeln!(f, "}}")?;
        }
        Ok(())
    }
}
