//! Token and node kinds of the lossless syntax tree.

/// Every kind of token and node. Tokens come first, then nodes.
#[allow(non_camel_case_types, clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u16)]
pub enum SyntaxKind {
    // Trivia.
    WHITESPACE,
    /// A newline. The parser decides whether it ends a statement (spec 1.2).
    NEWLINE,
    COMMENT,
    DOC_COMMENT,
    /// A byte order mark at the start of the file.
    BOM,

    // Literals and names.
    IDENT,
    INT,
    FLOAT,
    /// `"` or `"""` opening a string.
    STRING_START,
    /// Literal text inside a string, escapes included.
    STRING_TEXT,
    /// `{` opening an interpolation inside a string.
    INTERP_START,
    /// `}` closing an interpolation.
    INTERP_END,
    /// `"` or `"""` closing a string.
    STRING_END,
    /// `r"..."` or `r#"..."#`.
    RAW_STRING,
    /// `'...'`: rejected (E0103) but kept as a string token.
    QUOTE_STRING,
    /// Text the lexer could not read.
    ERROR_TOKEN,

    // Keywords.
    ANY_KW,
    AS_KW,
    BREAK_KW,
    CONST_KW,
    CONTINUE_KW,
    ELSE_KW,
    ENSURES_KW,
    ENUM_KW,
    EXTERN_KW,
    FALSE_KW,
    FN_KW,
    FOR_KW,
    IF_KW,
    IMPL_KW,
    IMPORT_KW,
    IN_KW,
    INOUT_KW,
    INTERFACE_KW,
    LET_KW,
    LOOP_KW,
    MATCH_KW,
    PUB_KW,
    REQUIRES_KW,
    RETURN_KW,
    SELECT_KW,
    SELF_KW,
    SELF_TYPE_KW,
    STRUCT_KW,
    TEST_KW,
    TRUE_KW,
    TYPE_KW,
    USES_KW,
    VAR_KW,
    WHERE_KW,
    WHILE_KW,

    // Punctuation.
    PLUS,
    MINUS,
    STAR,
    SLASH,
    PERCENT,
    AMP,
    PIPE,
    CARET,
    SHL,
    SHR,
    BANG,
    EQ2,
    NEQ,
    LT,
    LTEQ,
    GT,
    GTEQ,
    AMP2,
    PIPE2,
    EQ,
    PLUSEQ,
    MINUSEQ,
    STAREQ,
    SLASHEQ,
    PERCENTEQ,
    AMPEQ,
    PIPEEQ,
    CARETEQ,
    SHLEQ,
    SHREQ,
    DOT,
    DOT2,
    DOT2EQ,
    COMMA,
    COLON,
    SEMI,
    QUESTION,
    AT,
    FAT_ARROW,
    THIN_ARROW,
    L_PAREN,
    R_PAREN,
    L_BRACK,
    R_BRACK,
    L_BRACE,
    R_BRACE,
    /// `++`, only to report it (E0120).
    PLUS2,
    /// `--`, only to report it (E0120).
    MINUS2,
    /// `/*`, only to report it (E0110).
    BLOCK_COMMENT_START,
    EOF,

    // Nodes.
    SOURCE_FILE,
    ERROR,
    ATTRIBUTE,
    VISIBILITY,
    IMPORT,
    IMPORT_LIST,
    IMPORT_ITEM,
    FN,
    PARAM_LIST,
    PARAM,
    SELF_PARAM,
    RET_TYPE,
    EFFECTS,
    CONTRACT,
    WHERE_CLAUSE,
    WHERE_PRED,
    GENERIC_PARAMS,
    GENERIC_PARAM,
    BOUNDS,
    STRUCT,
    FIELD_LIST,
    FIELD,
    ENUM,
    VARIANT_LIST,
    VARIANT,
    INTERFACE,
    SUPER_INTERFACES,
    ASSOC_TYPE,
    IMPL,
    ITEM_LIST,
    TYPE_ALIAS,
    CONST,
    TEST,
    EXTERN_BLOCK,
    EXTERN_HANDLE,
    EXTERN_STRUCT,
    EXTERN_ENUM,
    EXTERN_ENUM_MEMBER,
    /// A top-level `let` or `var`, rejected (E0111).
    TOP_LEVEL_VAR,

    // Types.
    PATH_TYPE,
    TYPE_ARGS,
    ASSOC_BINDING,
    LIST_TYPE,
    MAP_TYPE,
    OPTION_TYPE,
    TUPLE_TYPE,
    UNIT_TYPE,
    FN_TYPE,
    FN_TYPE_PARAM,
    ANY_TYPE,
    SELF_TYPE,
    PATH,
    PATH_SEGMENT,

    // Statements.
    BLOCK,
    LET_STMT,
    LET_ELSE,
    ASSIGN_STMT,
    EXPR_STMT,
    /// An item written inside a block, rejected.
    NESTED_ITEM,

    // Expressions.
    LITERAL,
    STRING,
    INTERPOLATION,
    PATH_EXPR,
    SELF_EXPR,
    PAREN_EXPR,
    TUPLE_EXPR,
    UNIT_EXPR,
    LIST_EXPR,
    MAP_EXPR,
    MAP_ENTRY,
    STRUCT_LIT,
    STRUCT_LIT_FIELD,
    STRUCT_BASE,
    CALL_EXPR,
    ARG_LIST,
    ARG,
    INDEX_EXPR,
    FIELD_EXPR,
    METHOD_CALL_EXPR,
    TRY_EXPR,
    PREFIX_EXPR,
    BIN_EXPR,
    RANGE_EXPR,
    IF_EXPR,
    LET_COND,
    MATCH_EXPR,
    MATCH_ARM_LIST,
    MATCH_ARM,
    MATCH_GUARD,
    WHILE_EXPR,
    FOR_EXPR,
    LOOP_EXPR,
    LABEL,
    BREAK_EXPR,
    CONTINUE_EXPR,
    RETURN_EXPR,
    CLOSURE_EXPR,
    CLOSURE_PARAM,
    SELECT_EXPR,
    SELECT_ARM,

    // Patterns.
    WILDCARD_PAT,
    BIND_PAT,
    AT_PAT,
    LITERAL_PAT,
    RANGE_PAT,
    TUPLE_PAT,
    VARIANT_PAT,
    PATH_PAT,
    STRUCT_PAT,
    STRUCT_PAT_FIELD,
    LIST_PAT,
    REST_PAT,
    OR_PAT,
    UNIT_PAT,
    __LAST,
}

use SyntaxKind::*;

impl SyntaxKind {
    pub fn is_trivia(self) -> bool {
        matches!(self, WHITESPACE | NEWLINE | COMMENT | DOC_COMMENT | BOM)
    }

    pub fn is_token(self) -> bool {
        (self as u16) <= (EOF as u16)
    }

    pub fn is_keyword(self) -> bool {
        (self as u16) >= (ANY_KW as u16) && (self as u16) <= (WHILE_KW as u16)
    }

    /// The keyword spelled `text`, if any.
    pub fn keyword(text: &str) -> Option<SyntaxKind> {
        Some(match text {
            "any" => ANY_KW,
            "as" => AS_KW,
            "break" => BREAK_KW,
            "const" => CONST_KW,
            "continue" => CONTINUE_KW,
            "else" => ELSE_KW,
            "ensures" => ENSURES_KW,
            "enum" => ENUM_KW,
            "extern" => EXTERN_KW,
            "false" => FALSE_KW,
            "fn" => FN_KW,
            "for" => FOR_KW,
            "if" => IF_KW,
            "impl" => IMPL_KW,
            "import" => IMPORT_KW,
            "in" => IN_KW,
            "inout" => INOUT_KW,
            "interface" => INTERFACE_KW,
            "let" => LET_KW,
            "loop" => LOOP_KW,
            "match" => MATCH_KW,
            "pub" => PUB_KW,
            "requires" => REQUIRES_KW,
            "return" => RETURN_KW,
            "select" => SELECT_KW,
            "self" => SELF_KW,
            "Self" => SELF_TYPE_KW,
            "struct" => STRUCT_KW,
            "test" => TEST_KW,
            "true" => TRUE_KW,
            "type" => TYPE_KW,
            "uses" => USES_KW,
            "var" => VAR_KW,
            "where" => WHERE_KW,
            "while" => WHILE_KW,
            _ => return None,
        })
    }

    /// Binary operators of spec 4.3, the ones that let a newline continue
    /// an expression (spec 1.2).
    pub fn is_binary_op(self) -> bool {
        matches!(
            self,
            PLUS | MINUS
                | STAR
                | SLASH
                | PERCENT
                | AMP
                | PIPE
                | CARET
                | SHL
                | SHR
                | EQ2
                | NEQ
                | LT
                | LTEQ
                | GT
                | GTEQ
                | AMP2
                | PIPE2
                | DOT2
                | DOT2EQ
        )
    }

    pub fn is_assign_op(self) -> bool {
        matches!(
            self,
            EQ | PLUSEQ
                | MINUSEQ
                | STAREQ
                | SLASHEQ
                | PERCENTEQ
                | AMPEQ
                | PIPEEQ
                | CARETEQ
                | SHLEQ
                | SHREQ
        )
    }

    /// The text of a fixed token, for messages.
    pub fn text(self) -> &'static str {
        match self {
            PLUS => "+",
            MINUS => "-",
            STAR => "*",
            SLASH => "/",
            PERCENT => "%",
            AMP => "&",
            PIPE => "|",
            CARET => "^",
            SHL => "<<",
            SHR => ">>",
            BANG => "!",
            EQ2 => "==",
            NEQ => "!=",
            LT => "<",
            LTEQ => "<=",
            GT => ">",
            GTEQ => ">=",
            AMP2 => "&&",
            PIPE2 => "||",
            EQ => "=",
            PLUSEQ => "+=",
            MINUSEQ => "-=",
            STAREQ => "*=",
            SLASHEQ => "/=",
            PERCENTEQ => "%=",
            AMPEQ => "&=",
            PIPEEQ => "|=",
            CARETEQ => "^=",
            SHLEQ => "<<=",
            SHREQ => ">>=",
            DOT => ".",
            DOT2 => "..",
            DOT2EQ => "..=",
            COMMA => ",",
            COLON => ":",
            SEMI => ";",
            QUESTION => "?",
            AT => "@",
            FAT_ARROW => "=>",
            THIN_ARROW => "->",
            L_PAREN => "(",
            R_PAREN => ")",
            L_BRACK => "[",
            R_BRACK => "]",
            L_BRACE => "{",
            R_BRACE => "}",
            PLUS2 => "++",
            MINUS2 => "--",
            NEWLINE => "a newline",
            EOF => "the end of the file",
            IDENT => "a name",
            INT => "an integer",
            FLOAT => "a float",
            STRING_START => "a string",
            ANY_KW => "any",
            AS_KW => "as",
            BREAK_KW => "break",
            CONST_KW => "const",
            CONTINUE_KW => "continue",
            ELSE_KW => "else",
            ENSURES_KW => "ensures",
            ENUM_KW => "enum",
            EXTERN_KW => "extern",
            FALSE_KW => "false",
            FN_KW => "fn",
            FOR_KW => "for",
            IF_KW => "if",
            IMPL_KW => "impl",
            IMPORT_KW => "import",
            IN_KW => "in",
            INOUT_KW => "inout",
            INTERFACE_KW => "interface",
            LET_KW => "let",
            LOOP_KW => "loop",
            MATCH_KW => "match",
            PUB_KW => "pub",
            REQUIRES_KW => "requires",
            RETURN_KW => "return",
            SELECT_KW => "select",
            SELF_KW => "self",
            SELF_TYPE_KW => "Self",
            STRUCT_KW => "struct",
            TEST_KW => "test",
            TRUE_KW => "true",
            TYPE_KW => "type",
            USES_KW => "uses",
            VAR_KW => "var",
            WHERE_KW => "where",
            WHILE_KW => "while",
            _ => "a token",
        }
    }
}
