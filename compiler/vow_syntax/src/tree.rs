//! The lossless syntax tree.
//!
//! Green nodes are immutable, position-free and shared: a node knows its
//! kind, its children and its text length. Red nodes ([`SyntaxNode`],
//! [`SyntaxToken`]) are cheap views that add an absolute offset, so the same
//! green subtree can sit at different places in two versions of a file.
//! Every byte of the source, including whitespace, comments and text the
//! parser could not use, is a token somewhere in the tree, so printing the
//! tree reproduces the file exactly.

use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use vow_diag::Span;

use crate::SyntaxKind;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct GreenToken(Arc<GreenTokenData>);

#[derive(PartialEq, Eq, Hash)]
struct GreenTokenData {
    kind: SyntaxKind,
    text: Box<str>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct GreenNode(Arc<GreenNodeData>);

#[derive(PartialEq, Eq, Hash)]
struct GreenNodeData {
    kind: SyntaxKind,
    len: u32,
    children: Box<[GreenElement]>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum GreenElement {
    Node(GreenNode),
    Token(GreenToken),
}

impl GreenToken {
    pub fn new(kind: SyntaxKind, text: &str) -> GreenToken {
        GreenToken(Arc::new(GreenTokenData {
            kind,
            text: text.into(),
        }))
    }

    pub fn kind(&self) -> SyntaxKind {
        self.0.kind
    }

    pub fn text(&self) -> &str {
        &self.0.text
    }
}

impl GreenNode {
    pub fn new(kind: SyntaxKind, children: Vec<GreenElement>) -> GreenNode {
        GreenNode::from_children(kind, children.into_boxed_slice())
    }

    fn from_children(kind: SyntaxKind, children: Box<[GreenElement]>) -> GreenNode {
        let len = children.iter().map(GreenElement::len).sum();
        GreenNode(Arc::new(GreenNodeData {
            kind,
            len,
            children,
        }))
    }

    pub fn kind(&self) -> SyntaxKind {
        self.0.kind
    }

    pub fn len(&self) -> u32 {
        self.0.len
    }

    pub fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    pub fn children(&self) -> &[GreenElement] {
        &self.0.children
    }
}

impl GreenElement {
    pub fn len(&self) -> u32 {
        match self {
            GreenElement::Node(n) => n.len(),
            GreenElement::Token(t) => t.text().len() as u32,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn kind(&self) -> SyntaxKind {
        match self {
            GreenElement::Node(n) => n.kind(),
            GreenElement::Token(t) => t.kind(),
        }
    }
}

/// A node at a position in a file.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SyntaxNode {
    green: GreenNode,
    offset: u32,
}

/// A token at a position in a file.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SyntaxToken {
    green: GreenToken,
    offset: u32,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum SyntaxElement {
    Node(SyntaxNode),
    Token(SyntaxToken),
}

impl SyntaxNode {
    pub fn new_root(green: GreenNode) -> SyntaxNode {
        SyntaxNode { green, offset: 0 }
    }

    /// A view of `green` placed at `offset`.
    pub fn at(green: GreenNode, offset: u32) -> SyntaxNode {
        SyntaxNode { green, offset }
    }

    pub fn green(&self) -> &GreenNode {
        &self.green
    }

    pub fn kind(&self) -> SyntaxKind {
        self.green.kind()
    }

    pub fn span(&self) -> Span {
        Span::new(self.offset, self.offset + self.green.len())
    }

    /// The span without leading and trailing trivia.
    pub fn trimmed_span(&self) -> Span {
        let mut toks = self.tokens().filter(|t| !t.kind().is_trivia());
        match toks.next() {
            None => Span::at(self.offset),
            Some(first) => {
                let last = toks.last().unwrap_or_else(|| first.clone());
                first.span().cover(last.span())
            }
        }
    }

    /// Children, nodes and tokens, in order.
    pub fn children_with_tokens(&self) -> impl Iterator<Item = SyntaxElement> + '_ {
        let mut offset = self.offset;
        self.green.children().iter().map(move |c| {
            let at = offset;
            offset += c.len();
            match c {
                GreenElement::Node(n) => SyntaxElement::Node(SyntaxNode {
                    green: n.clone(),
                    offset: at,
                }),
                GreenElement::Token(t) => SyntaxElement::Token(SyntaxToken {
                    green: t.clone(),
                    offset: at,
                }),
            }
        })
    }

    /// Child nodes in order.
    pub fn children(&self) -> impl Iterator<Item = SyntaxNode> + '_ {
        self.children_with_tokens().filter_map(|e| match e {
            SyntaxElement::Node(n) => Some(n),
            SyntaxElement::Token(_) => None,
        })
    }

    /// Child tokens in order, trivia included.
    pub fn child_tokens(&self) -> impl Iterator<Item = SyntaxToken> + '_ {
        self.children_with_tokens().filter_map(|e| match e {
            SyntaxElement::Token(t) => Some(t),
            SyntaxElement::Node(_) => None,
        })
    }

    pub fn child(&self, kind: SyntaxKind) -> Option<SyntaxNode> {
        self.children().find(|c| c.kind() == kind)
    }

    pub fn children_of(&self, kind: SyntaxKind) -> impl Iterator<Item = SyntaxNode> + '_ {
        self.children().filter(move |c| c.kind() == kind)
    }

    pub fn token(&self, kind: SyntaxKind) -> Option<SyntaxToken> {
        self.child_tokens().find(|t| t.kind() == kind)
    }

    /// Every token of the subtree in order, trivia included.
    pub fn tokens(&self) -> impl Iterator<Item = SyntaxToken> {
        let mut stack = vec![self.clone()];
        let mut pending: Vec<SyntaxElement> = Vec::new();
        std::iter::from_fn(move || loop {
            if let Some(e) = pending.pop() {
                match e {
                    SyntaxElement::Token(t) => return Some(t),
                    SyntaxElement::Node(n) => stack.push(n),
                }
            }
            let n = stack.pop()?;
            let mut kids: Vec<SyntaxElement> = n.children_with_tokens().collect();
            kids.reverse();
            pending.extend(kids);
        })
    }

    /// The node and all nodes below it, in preorder.
    pub fn descendants(&self) -> impl Iterator<Item = SyntaxNode> {
        let mut stack = vec![self.clone()];
        std::iter::from_fn(move || {
            let n = stack.pop()?;
            let mut kids: Vec<SyntaxNode> = n.children().collect();
            kids.reverse();
            stack.extend(kids);
            Some(n)
        })
    }

    /// The source text of the subtree.
    pub fn text(&self) -> String {
        let mut s = String::with_capacity(self.green.len() as usize);
        write_green(&self.green, &mut s);
        s
    }

    /// The first non-trivia token.
    pub fn first_token(&self) -> Option<SyntaxToken> {
        self.tokens().find(|t| !t.kind().is_trivia())
    }

    /// The last non-trivia token.
    pub fn last_token(&self) -> Option<SyntaxToken> {
        self.tokens().filter(|t| !t.kind().is_trivia()).last()
    }
}

fn write_green(n: &GreenNode, out: &mut String) {
    for c in n.children() {
        match c {
            GreenElement::Node(n) => write_green(n, out),
            GreenElement::Token(t) => out.push_str(t.text()),
        }
    }
}

impl SyntaxToken {
    pub fn kind(&self) -> SyntaxKind {
        self.green.kind()
    }

    pub fn text(&self) -> &str {
        self.green.text()
    }

    pub fn span(&self) -> Span {
        Span::new(self.offset, self.offset + self.green.text().len() as u32)
    }
}

impl SyntaxElement {
    pub fn kind(&self) -> SyntaxKind {
        match self {
            SyntaxElement::Node(n) => n.kind(),
            SyntaxElement::Token(t) => t.kind(),
        }
    }

    pub fn span(&self) -> Span {
        match self {
            SyntaxElement::Node(n) => n.span(),
            SyntaxElement::Token(t) => t.span(),
        }
    }
}

impl fmt::Debug for SyntaxNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn go(n: &SyntaxNode, depth: usize, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            writeln!(
                f,
                "{:indent$}{:?}@{}",
                "",
                n.kind(),
                n.span(),
                indent = depth * 2
            )?;
            for c in n.children_with_tokens() {
                match c {
                    SyntaxElement::Node(c) => go(&c, depth + 1, f)?,
                    SyntaxElement::Token(t) => writeln!(
                        f,
                        "{:indent$}{:?}@{} {:?}",
                        "",
                        t.kind(),
                        t.span(),
                        t.text(),
                        indent = (depth + 1) * 2
                    )?,
                }
            }
            Ok(())
        }
        go(self, 0, f)
    }
}

impl fmt::Debug for GreenNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}({})", self.kind(), self.len())
    }
}

impl fmt::Debug for SyntaxToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}@{} {:?}", self.kind(), self.span(), self.text())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Checkpoint {
    depth: usize,
    index: usize,
}

/// Builds a green tree from start, token and finish events.
///
/// Children of all open nodes share one buffer; a node's children are the
/// tail of the buffer from where it started, so building allocates once per
/// node rather than once per growing child list.
#[derive(Default)]
pub struct TreeBuilder {
    /// Open nodes: kind and where their children start in `children`.
    stack: Vec<(SyntaxKind, usize)>,
    children: Vec<GreenElement>,
    root: Option<GreenNode>,
    /// Short tokens (keywords, punctuation, indentation, common names) are
    /// shared rather than allocated each time, keyed by a hash of kind and
    /// text.
    cache: HashMap<u64, GreenToken, BuildHasherDefault<IdHasher>>,
}

/// The cache keys are already hashes.
#[derive(Default)]
pub struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 << 8) | b as u64;
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

fn token_key(kind: SyntaxKind, text: &str) -> u64 {
    // FNV-1a over the kind and the text.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in (kind as u16).to_le_bytes().iter().chain(text.as_bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

impl TreeBuilder {
    pub fn start(&mut self, kind: SyntaxKind) {
        self.stack.push((kind, self.children.len()));
    }

    pub fn token(&mut self, kind: SyntaxKind, text: &str) {
        assert!(!self.stack.is_empty(), "token outside a node");
        let green = if text.len() <= 16 {
            let key = token_key(kind, text);
            match self.cache.get(&key) {
                Some(g) if g.kind() == kind && g.text() == text => g.clone(),
                Some(_) => GreenToken::new(kind, text),
                None => {
                    let g = GreenToken::new(kind, text);
                    self.cache.insert(key, g.clone());
                    g
                }
            }
        } else {
            GreenToken::new(kind, text)
        };
        self.children.push(GreenElement::Token(green));
    }

    pub fn finish(&mut self) {
        let (kind, first) = self.stack.pop().expect("unbalanced finish");
        let kids: Box<[GreenElement]> = self.children.drain(first..).collect();
        let node = GreenNode::from_children(kind, kids);
        if self.stack.is_empty() {
            self.root = Some(node);
        } else {
            self.children.push(GreenElement::Node(node));
        }
    }

    /// A point between children of the current node, to wrap everything
    /// built after it into a new node later.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            depth: self.stack.len(),
            index: self.children.len(),
        }
    }

    /// Starts a node that adopts the children built since `cp`.
    pub fn start_at(&mut self, cp: Checkpoint, kind: SyntaxKind) {
        assert_eq!(cp.depth, self.stack.len(), "checkpoint from another node");
        assert!(!self.stack.is_empty(), "checkpoint outside a node");
        self.stack.push((kind, cp.index));
    }

    pub fn build(self) -> GreenNode {
        assert!(self.stack.is_empty(), "unfinished nodes");
        self.root.expect("no root node")
    }
}
