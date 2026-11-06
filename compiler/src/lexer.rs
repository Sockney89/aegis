use crate::token::{Token, TokenKind};
use std::collections::VecDeque;

pub struct Lexer<'a> {
    #[allow(dead_code)]
    source: &'a str,
    chars: Vec<char>,
    pos: usize,
    line: usize,
    col: usize,
    pending: VecDeque<Token>,
}

#[derive(Debug)]
pub struct LexError {
    pub message: String,
    pub line: usize,
    pub col: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            chars: source.chars().collect(),
            pos: 0,
            line: 1,
            col: 1,
            pending: VecDeque::new(),
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.get(self.pos + 1).copied()
    }

    fn peek_next_next(&self) -> Option<char> {
        self.chars.get(self.pos + 2).copied()
    }

    fn advance(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    pub fn tokenize(&mut self) -> Result<Vec<Token>, LexError> {
        let mut tokens = Vec::new();
        loop {
            let tok = self.next_token()?;
            let is_eof = tok.kind == TokenKind::Eof;
            tokens.push(tok);
            if is_eof {
                break;
            }
        }
        Ok(tokens)
    }

    fn next_token(&mut self) -> Result<Token, LexError> {
        if let Some(tok) = self.pending.pop_front() {
            return Ok(tok);
        }
        self.skip_whitespace_and_comments();
        let line = self.line;
        let col = self.col;
        let offset = self.pos;
        let kind = self.scan_char(line, col)?;
        Ok(Token::new(kind, line, col, offset))
    }

    fn scan_char(&mut self, line: usize, col: usize) -> Result<TokenKind, LexError> {
        let Some(c) = self.peek() else {
            return Ok(TokenKind::Eof);
        };
        match c {
            '(' => { self.advance(); Ok(TokenKind::LParen) }
            ')' => { self.advance(); Ok(TokenKind::RParen) }
            '{' => { self.advance(); Ok(TokenKind::LBrace) }
            '}' => { self.advance(); Ok(TokenKind::RBrace) }
            '[' => { self.advance(); Ok(TokenKind::LBracket) }
            ']' => { self.advance(); Ok(TokenKind::RBracket) }
            ',' => { self.advance(); Ok(TokenKind::Comma) }
            ':' => {
                self.advance();
                if self.peek() == Some(':') {
                    self.advance();
                    Ok(TokenKind::ColonColon)
                } else {
                    Ok(TokenKind::Colon)
                }
            }
            ';' => { self.advance(); Ok(TokenKind::Semicolon) }
            '.' => {
                self.advance();
                if self.peek() == Some('.') {
                    self.advance();
                    Ok(TokenKind::DotDot)
                } else {
                    Ok(TokenKind::Dot)
                }
            }
            '\\' => { self.advance(); Ok(TokenKind::Backslash) }
            '_' => { self.advance(); Ok(TokenKind::Underscore) }
            '+' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::PlusAssign)
                } else {
                    Ok(TokenKind::Plus)
                }
            }
            '-' => {
                self.advance();
                if self.peek() == Some('>') {
                    self.advance();
                    Ok(TokenKind::Arrow)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::MinusAssign)
                } else {
                    Ok(TokenKind::Minus)
                }
            }
            '*' => {
                self.advance();
                if self.peek() == Some('*') {
                    self.advance();
                    Ok(TokenKind::StarStar)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::StarAssign)
                } else {
                    Ok(TokenKind::Star)
                }
            }
            '/' => {
                if self.peek_next() == Some('/') && self.peek_next_next() == Some('/') {
                    self.advance();
                    self.advance();
                    self.advance();
                    let mut text = String::new();
                    while let Some(c) = self.peek() {
                        if c == '\n' { break; }
                        text.push(c);
                        self.advance();
                    }
                    Ok(TokenKind::DocComment(text.trim().to_string()))
                } else {
                    self.advance();
                    if self.peek() == Some('=') {
                        self.advance();
                        Ok(TokenKind::SlashAssign)
                    } else {
                        Ok(TokenKind::Slash)
                    }
                }
            }
            '%' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::PercentAssign)
                } else {
                    Ok(TokenKind::Percent)
                }
            }
            '=' => {
                self.advance();
                if self.peek() == Some('>') {
                    self.advance();
                    Ok(TokenKind::Arrow)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::Eq)
                } else {
                    Ok(TokenKind::Assign)
                }
            }
            '!' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::NotEq)
                } else {
                    Ok(TokenKind::Not)
                }
            }
            '<' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::Lte)
                } else if self.peek() == Some('<') {
                    self.advance();
                    if self.peek() == Some('=') {
                        self.advance();
                        Ok(TokenKind::ShlAssign)
                    } else {
                        Ok(TokenKind::Shl)
                    }
                } else {
                    Ok(TokenKind::Lt)
                }
            }
            '>' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::Gte)
                } else if self.peek() == Some('>') {
                    self.advance();
                    if self.peek() == Some('=') {
                        self.advance();
                        Ok(TokenKind::ShrAssign)
                    } else {
                        Ok(TokenKind::Shr)
                    }
                } else {
                    Ok(TokenKind::Gt)
                }
            }
            '&' => {
                self.advance();
                if self.peek() == Some('&') {
                    self.advance();
                    Ok(TokenKind::And)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::BandAssign)
                } else {
                    Ok(TokenKind::Ampersand)
                }
            }
            '|' => {
                self.advance();
                if self.peek() == Some('|') {
                    self.advance();
                    Ok(TokenKind::Or)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::BorAssign)
                } else {
                    Ok(TokenKind::Pipe)
                }
            }
            '^' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(TokenKind::XorAssign)
                } else {
                    Ok(TokenKind::Caret)
                }
            }
            '~' => { self.advance(); Ok(TokenKind::Tilde) }
            '@' => { self.advance(); Ok(TokenKind::At) }
            '?' => { self.advance(); Ok(TokenKind::Question) }
            '"' => self.read_string(line, col, self.pos),
            '`' => self.read_raw_string(line, col, self.pos),
            '\n' => {
                self.advance();
                Ok(TokenKind::Newline)
            }
            '0'..='9' => self.read_number(line, col, self.pos),
            c if c.is_alphabetic() => Ok(self.read_ident(line, col, self.pos)),
            _ => Err(self.error(&format!("unexpected character '{}'", c))),
        }
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(c) if c == ' ' || c == '\t' || c == '\r') {
                self.advance();
            }
            // doc comment: /// (emit as token, do not skip)
            if self.peek() == Some('/') && self.peek_next() == Some('/') && self.peek_next_next() == Some('/') {
                break;
            }
            // line comment: //
            if self.peek() == Some('/') && self.peek_next() == Some('/') {
                while let Some(c) = self.peek() {
                    if c == '\n' {
                        break;
                    }
                    self.advance();
                }
            // block comment: /* */
            } else if self.peek() == Some('/') && self.peek_next() == Some('*') {
                self.advance();
                self.advance();
                let mut depth = 1;
                while depth > 0 {
                    match self.advance() {
                        Some('/') if self.peek() == Some('*') => {
                            self.advance();
                            depth += 1;
                        }
                        Some('*') if self.peek() == Some('/') => {
                            self.advance();
                            depth -= 1;
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
            } else {
                break;
            }
        }
    }

    fn read_ident(&mut self, _line: usize, _col: usize, _offset: usize) -> TokenKind {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' {
                s.push(c);
                self.advance();
            } else {
                break;
            }
        }
        match s.as_str() {
            "struct" => TokenKind::Struct,
            "impl" => TokenKind::Impl,
            "fn" => TokenKind::Fn,
            "loop" => TokenKind::Loop,
            "while" => TokenKind::While,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "let" => TokenKind::Let,
            "mut" => TokenKind::Mut,
            "const" => TokenKind::Const,
            "requires" => TokenKind::Requires,
            "ensures" => TokenKind::Ensures,
            // "old" is contextual: only special inside `ensures(...)`. Treat as
            // a normal identifier everywhere else so it can be used as a name.
            "emit" => TokenKind::Emit,
            "on" => TokenKind::On,
            "return" => TokenKind::Return,
            "ok" => TokenKind::Ok,
            "err" => TokenKind::Err,
            "some" => TokenKind::Some,
            "none" => TokenKind::None,
            "import" => TokenKind::Import,
            "in" => TokenKind::In,
            "trait" => TokenKind::Trait,
            "for" => TokenKind::For,
            "pub" => TokenKind::Pub,
            "extern" => TokenKind::Extern,
            "after" => TokenKind::After,
            "enum" => TokenKind::Enum,
            "null" => TokenKind::Null,
            "true" => TokenKind::Bool(true),
            "false" => TokenKind::Bool(false),
            _ => TokenKind::Ident(s),
        }
    }

    fn read_number(&mut self, _line: usize, _col: usize, _offset: usize) -> Result<TokenKind, LexError> {
        let mut s = String::new();
        let mut is_float = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                s.push(c);
                self.advance();
            } else if c == '_' {
                self.advance();
            } else if c == '.' && self.peek_next().map_or(false, |n| n.is_ascii_digit()) {
                is_float = true;
                s.push('.');
                self.advance();
            } else {
                break;
            }
        }
        if is_float {
            Ok(TokenKind::Float(s.parse::<f64>().map_err(|e| self.error(&e.to_string()))?))
        } else {
            Ok(TokenKind::Int(s.parse::<i64>().map_err(|e| self.error(&e.to_string()))?))
        }
    }

    fn read_string(&mut self, line: usize, col: usize, offset: usize) -> Result<TokenKind, LexError> {
        self.advance(); // opening quote
        let mut tokens: Vec<Token> = Vec::new();
        let mut literal = String::new();

        loop {
            let Some(c) = self.advance() else {
                return Err(self.error("unterminated string literal"));
            };
            if c == '"' {
                if tokens.is_empty() {
                    return Ok(TokenKind::Str(literal));
                }
                if !literal.is_empty() {
                    tokens.push(Token::new(TokenKind::StrPart(literal), line, col, offset));
                }
                self.pending.extend(tokens);
                return Ok(self.pending.pop_front().unwrap().kind);
            }
            if c == '\\' {
                let Some(esc) = self.advance() else {
                    return Err(self.error("unterminated escape sequence"));
                };
                match esc {
                    'n' => literal.push('\n'),
                    't' => literal.push('\t'),
                    'r' => literal.push('\r'),
                    '\\' => literal.push('\\'),
                    '"' => literal.push('"'),
                    '0' => literal.push('\0'),
                    '{' => literal.push('{'),
                    '}' => literal.push('}'),
                    _ => return Err(self.error(&format!("invalid escape '\\{}'", esc))),
                }
            } else if c == '{' {
                if !literal.is_empty() {
                    tokens.push(Token::new(TokenKind::StrPart(literal.clone()), line, col, offset));
                    literal.clear();
                }
                tokens.push(Token::new(TokenKind::InterpStart, line, col, offset));
                self.lex_interp_body(&mut tokens)?;
            } else {
                literal.push(c);
            }
        }
    }

    fn read_raw_string(&mut self, _line: usize, _col: usize, _offset: usize) -> Result<TokenKind, LexError> {
        self.advance(); // opening backtick
        let mut literal = String::new();
        loop {
            let Some(c) = self.advance() else {
                return Err(self.error("unterminated raw string literal"));
            };
            if c == '`' {
                return Ok(TokenKind::Str(literal));
            }
            if c == '\\' {
                // only backtick escape in raw strings
                if self.peek() == Some('`') {
                    self.advance();
                    literal.push('`');
                } else {
                    literal.push('\\');
                }
            } else {
                literal.push(c);
            }
        }
    }

    fn lex_interp_body(&mut self, tokens: &mut Vec<Token>) -> Result<(), LexError> {
        let mut depth = 1u32;
        loop {
            while matches!(self.peek(), Some(c) if c == ' ' || c == '\t' || c == '\r' || c == '\n') {
                self.advance();
            }
            let line = self.line;
            let col = self.col;
            let offset = self.pos;

            let c = self.peek().ok_or_else(|| LexError {
                message: "unterminated interpolation".into(),
                line: self.line,
                col: self.col,
            })?;

            match c {
                '{' => {
                    depth += 1;
                    self.advance();
                    tokens.push(Token::new(TokenKind::LBrace, line, col, offset));
                }
                '}' => {
                    if depth == 1 {
                        self.advance();
                        tokens.push(Token::new(TokenKind::InterpEnd, line, col, offset));
                        return Ok(());
                    }
                    depth -= 1;
                    self.advance();
                    tokens.push(Token::new(TokenKind::RBrace, line, col, offset));
                }
                ':' if depth == 1 && self.peek_next() != Some(':') => {
                    // L6: a top-level colon separates the expression from a
                    // format specifier. Everything up to the closing `}` is
                    // captured verbatim so `.3f`/`>8`/`05d` never tokenize as
                    // dot+int+ident.
                    self.advance();
                    let mut spec = String::new();
                    loop {
                        let Some(sc) = self.peek() else {
                            return Err(LexError {
                                message: "unterminated interpolation".into(),
                                line: self.line,
                                col: self.col,
                            });
                        };
                        if sc == '}' {
                            break;
                        }
                        spec.push(sc);
                        self.advance();
                    }
                    self.advance();
                    tokens.push(Token::new(TokenKind::FormatSpec(spec), line, col, offset));
                    tokens.push(Token::new(TokenKind::InterpEnd, line, col, offset));
                    return Ok(());
                }
                '"' => {
                    return Err(LexError {
                        message: "string literals inside interpolation are not supported".into(),
                        line: self.line,
                        col: self.col,
                    });
                }
                _ => {
                    let kind = self.scan_char(line, col)?;
                    tokens.push(Token::new(kind, line, col, offset));
                }
            }
        }
    }

    fn error(&self, msg: &str) -> LexError {
        LexError {
            message: msg.to_string(),
            line: self.line,
            col: self.col,
        }
    }
}
