//! The kinds of tokens and nodes, in one enum so that a tree stores either in one byte.

/// A token kind or a node kind. Tokens come first, nodes after `Eof`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Kind {
    // Trivia: never a token. The tree keeps it as the gaps between tokens' spans, and `trivia` names
    // the pieces of a gap with these kinds.
    Whitespace,
    LineComment,
    BlockComment,

    // Words and literals.
    Ident,
    Int,
    Float,
    /// A string literal with its quotes; unfinished, up to the end of its line. With a reserved prefix,
    /// from the prefix on.
    Str,
    /// `'a'`, with its quotes.
    Char,
    /// An f-string without values, `f"text"`; unfinished, up to the end of its line.
    FStr,
    /// The parts of an f-string with values: `f"text{`, then the tokens of the value, `}text{` between two
    /// values, and `}text"`. There is always a start; an unfinished string may lack its end, and has no line
    /// break in it.
    FStrStart,
    FStrMid,
    FStrEnd,

    // Keywords.
    BreakKw,
    ContinueKw,
    ElseKw,
    FalseKw,
    FnKw,
    IfKw,
    LetKw,
    LoopKw,
    MutKw,
    ReturnKw,
    StructKw,
    TrueKw,
    WhileKw,

    // Keywords that nothing but an error uses yet: `is_reserved`.
    ConstKw,
    DynKw,
    EnumKw,
    ExternKw,
    ForKw,
    ImplKw,
    InKw,
    MoveKw,
    NoneKw,
    PubKw,
    /// `self`
    SelfKw,
    /// `Self`
    SelfTypeKw,
    ThrowKw,
    ThrowsKw,
    TraitKw,
    TypeKw,
    UseKw,
    WhenKw,
    WhereKw,
    WithKw,

    // Punctuation.
    Amp,
    AmpAmp,
    AmpEq,
    Arrow,
    Bang,
    Caret,
    CaretEq,
    Colon,
    Comma,
    Dot,
    DotDot,
    Eq,
    EqEq,
    Ge,
    Gt,
    LBrace,
    LBracket,
    LParen,
    Le,
    Lt,
    Minus,
    MinusEq,
    Neq,
    Percent,
    PercentEq,
    Pipe,
    PipeEq,
    PipePipe,
    Plus,
    PlusEq,
    Question,
    RBrace,
    RBracket,
    RParen,
    Semi,
    Shl,
    ShlEq,
    Shr,
    ShrEq,
    Slash,
    SlashEq,
    Star,
    StarEq,

    /// A character the language has no use for, one per token.
    ErrorToken,
    /// Empty, at the end of the text.
    Eof,

    // Nodes.
    File,
    Fn,
    ParamList,
    Param,
    RetType,
    /// A `requires` clause: the word, an `Ident`, and its condition.
    Requires,
    /// An `ensures` clause.
    Ensures,
    Struct,
    FieldList,
    FieldDef,
    NameType,
    ArrayType,
    SliceType,
    RefType,
    Block,
    LetStmt,
    ExprStmt,
    EmptyStmt,
    Literal,
    NameExpr,
    ParenExpr,
    ArrayExpr,
    ArrayRepeatExpr,
    StructExpr,
    FieldInit,
    CallExpr,
    ArgList,
    IndexExpr,
    FieldExpr,
    PrefixExpr,
    RefExpr,
    BinExpr,
    IfExpr,
    WhileExpr,
    LoopExpr,
    BreakExpr,
    ContinueExpr,
    ReturnExpr,
    /// Tokens the parser could not place, kept so that no byte is lost.
    Error,
}

impl Kind {
    /// Whitespace and comments.
    pub fn is_trivia(self) -> bool {
        matches!(self, Kind::Whitespace | Kind::LineComment | Kind::BlockComment)
    }

    /// A keyword that later steps give a meaning (docs/syntax.md, "Words").
    pub fn is_reserved(self) -> bool {
        (Kind::ConstKw..=Kind::WithKw).contains(&self)
    }

    /// A node kind rather than a token kind.
    pub fn is_node(self) -> bool {
        self > Kind::Eof
    }
}
