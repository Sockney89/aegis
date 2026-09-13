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
    Old,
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
    Pub,
    Extern,
    After,

    // Literals
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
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

    // Operators
    Plus,
    Minus,
    Star,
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
