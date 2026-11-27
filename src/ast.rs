//! Abstract syntax tree.

use crate::source::Span;

#[derive(Clone, Debug)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Module {
    pub file: u32,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug)]
pub enum Item {
    Fn(FnDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Interface(InterfaceDecl),
    Impl(ImplDecl),
    Import(ImportDecl),
    Const(ConstDecl),
    Test(TestDecl),
    TypeAlias(TypeAliasDecl),
}

#[derive(Clone, Debug)]
pub struct GenericParam {
    pub name: Ident,
    pub bounds: Vec<TypeExpr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfKind {
    Value,
    Inout,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Ident,
    pub ty: TypeExpr,
    pub inout: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EffectSpec {
    /// Named effects.
    pub names: Vec<Ident>,
    /// `uses *` : effect-forwarding (only valid on function-typed params).
    pub star: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub name: Ident,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub self_param: Option<(SelfKind, Span)>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub effects: Option<EffectSpec>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub body: Option<Block>,
    /// `extern "c_name"`.
    pub extern_name: Option<String>,
    pub span: Span,
    /// Span of the signature up to (not including) the body.
    pub sig_span: Span,
}

#[derive(Clone, Debug)]
pub struct FieldDecl {
    pub name: Ident,
    pub ty: TypeExpr,
    pub is_pub: bool,
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub name: Ident,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDecl {
    pub name: Ident,
    /// Field names are optional: `Circle(center: Point, radius: Float)` or `Some(T)`.
    pub fields: Vec<(Option<Ident>, TypeExpr)>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub name: Ident,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<VariantDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct InterfaceDecl {
    pub name: Ident,
    pub is_pub: bool,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ImplDecl {
    pub generics: Vec<GenericParam>,
    pub interface: Option<TypeExpr>,
    pub target: TypeExpr,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ImportDecl {
    pub path: Vec<Ident>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ConstDecl {
    pub name: Ident,
    pub is_pub: bool,
    pub ty: Option<TypeExpr>,
    pub value: Expr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TestDecl {
    pub name: String,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TypeAliasDecl {
    pub name: Ident,
    pub is_pub: bool,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TypeExprKind {
    /// `Int`, `Map[Str, Int]`, `json.Value`
    Named { path: Vec<Ident>, args: Vec<TypeExpr> },
    List(Box<TypeExpr>),
    Option(Box<TypeExpr>),
    Tuple(Vec<TypeExpr>),
    Fn { params: Vec<TypeExpr>, ret: Option<Box<TypeExpr>>, effects: Option<EffectSpec> },
    Unit,
    SelfType,
}

#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Let { pat: Pattern, ty: Option<TypeExpr>, value: Option<Expr>, mutable: bool },
    Assign { target: Expr, op: AssignOp, value: Expr },
    Expr(Expr),
    Return(Option<Expr>),
    Break,
    Continue,
    While { cond: Expr, body: Block },
    For { pat: Pattern, iter: Expr, body: Block },
    Loop(Block),
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn text(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, Debug)]
pub enum StrPiece {
    Lit(String),
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub inout: bool,
    pub name: Option<Ident>,
    pub expr: Expr,
}

#[derive(Clone, Debug)]
pub struct MatchArm {
    pub pat: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ClosureParam {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
}

pub type ExprId = u32;

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Vec<StrPiece>),
    Unit,
    Ident(String),
    SelfValue,
    Call { callee: Box<Expr>, args: Vec<Arg> },
    Field { obj: Box<Expr>, name: Ident },
    Index { obj: Box<Expr>, indices: Vec<Expr> },
    Unary { op: UnOp, expr: Box<Expr> },
    Binary { op: BinOp, lhs: Box<Expr>, rhs: Box<Expr> },
    If { cond: Box<Expr>, then: Block, els: Option<Box<Expr>> },
    /// `if let Some(x) = e { } else { }`
    IfLet { pat: Pattern, value: Box<Expr>, then: Block, els: Option<Box<Expr>> },
    Match { scrut: Box<Expr>, arms: Vec<MatchArm> },
    Block(Block),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Tuple(Vec<Expr>),
    StructLit { path: Vec<Ident>, type_args: Vec<TypeExpr>, fields: Vec<(Ident, Expr)>, spread: Option<Box<Expr>> },
    Closure { params: Vec<ClosureParam>, ret: Option<TypeExpr>, body: Box<Expr> },
    Range { lo: Box<Expr>, hi: Box<Expr>, inclusive: bool },
    Try(Box<Expr>),
    Error,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: ExprId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatternKind {
    Wildcard,
    Bind { name: String, mutable: bool },
    Int(i64),
    Str(String),
    Bool(bool),
    Tuple(Vec<Pattern>),
    /// `Some(x)`, `Shape.Circle(c, r)`, `None`, `Color.Red`
    Variant { path: Vec<Ident>, fields: Vec<Pattern>, has_parens: bool },
    /// `Point { x, y: py, .. }`
    Struct { path: Vec<Ident>, fields: Vec<(Ident, Pattern)>, rest: bool },
    Or(Vec<Pattern>),
    Range { lo: i64, hi: i64, inclusive: bool },
}

#[derive(Clone, Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}
