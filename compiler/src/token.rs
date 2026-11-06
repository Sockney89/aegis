#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Struct,
    Impl,
    Fn,
    Loop,
    While,
    Break,
    Continue,
    If,
    Else,
    Match,
    Let,
    Mut,
    Const,
    Requires,
    Ensures,
    Emit,
    On,
    Return,
    Ok,
    Err,
    Some,
    None,
    Import,
    In,
    Trait,
    For,
    Enum,
    Pub,
    Extern,
    After,
    /// I2: the null opaque-pointer literal.
    Null,

    // Literals
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    /// Literal chunk of an interpolated string (v1: `"a {x} b"`).
    StrPart(String),
    /// `{` opening an interpolation expression inside a string literal.
    InterpStart,
    /// `}` closing an interpolation expression inside a string literal.
    InterpEnd,
    /// Format specifier inside an interpolation hole: the raw text after
    /// `{expr:` up to the closing `}` (e.g. `.3f`, `>8`, `05d`).
    FormatSpec(String),
    /// A `///` doc comment line (text after the marker, trimmed).
    DocComment(String),
    Bool(bool),

    // Symbols
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    ColonColon,
    Semicolon,
    Newline,
    Dot,
    DotDot,
    Arrow,
    Backslash,
    Underscore,
    Ampersand,
    Caret,
    Tilde,

    // Operators
    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    Percent,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PercentAssign,
    Assign,
    Eq,
    NotEq,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
    Pipe,
    Shl,
    Shr,
    BandAssign,
    BorAssign,
    XorAssign,
    ShlAssign,
    ShrAssign,
    Not,
    At,
    Question,

    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokenKind,
    pub line: usize,
    pub col: usize,
    #[allow(dead_code)]
    pub offset: usize,
}

impl Token {
    pub fn new(kind: TokenKind, line: usize, col: usize, offset: usize) -> Self {
        Self { kind, line, col, offset }
    }
}
