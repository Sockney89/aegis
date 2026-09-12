use crate::token::{Token, TokenKind};

pub struct Lexer<'a> {
    #[allow(dead_code)]
    source: &'a str,
    chars: Vec<char>,
    pos: usize,
    line: usize,
    col: usize,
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
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.get(self.pos + 1).copied()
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
        self.skip_whitespace_and_comments();
        let line = self.line;
        let col = self.col;
        let offset = self.pos;

        let Some(c) = self.peek() else {
            return Ok(Token::new(TokenKind::Eof, line, col, offset));
        };

        let kind = match c {
            '(' => { self.advance(); TokenKind::LParen }
            ')' => { self.advance(); TokenKind::RParen }
            '{' => { self.advance(); TokenKind::LBrace }
            '}' => { self.advance(); TokenKind::RBrace }
            '[' => { self.advance(); TokenKind::LBracket }
            ']' => { self.advance(); TokenKind::RBracket }
            ',' => { self.advance(); TokenKind::Comma }
            ':' => {
                self.advance();
                if self.peek() == Some(':') {
                    self.advance();
                    TokenKind::ColonColon
                } else {
                    TokenKind::Colon
                }
            }
            ';' => { self.advance(); TokenKind::Semicolon }
            '.' => {
                self.advance();
                if self.peek() == Some('.') {
                    self.advance();
                    TokenKind::DotDot
                } else {
                    TokenKind::Dot
                }
            }
            '\\' => { self.advance(); TokenKind::Backslash }
            '_' => { self.advance(); TokenKind::Underscore }
            '+' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::PlusAssign
                } else {
                    TokenKind::Plus
                }
            }
            '-' => {
                self.advance();
                if self.peek() == Some('>') {
                    self.advance();
                    TokenKind::Arrow
                } else if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::MinusAssign
                } else {
                    TokenKind::Minus
                }
            }
            '*' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::StarAssign
                } else {
                    TokenKind::Star
                }
            }
            '/' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::SlashAssign
                } else {
                    TokenKind::Slash
                }
            }
            '%' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::PercentAssign
                } else {
                    TokenKind::Percent
                }
            }
            '=' => {
                self.advance();
                if self.peek() == Some('>') {
                    self.advance();
                    TokenKind::Arrow
                } else if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::Eq
                } else {
                    TokenKind::Assign
                }
            }
            '!' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::NotEq
                } else {
                    TokenKind::Not
                }
            }
            '<' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::Lte
                } else {
                    TokenKind::Lt
                }
            }
            '>' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    TokenKind::Gte
                } else {
                    TokenKind::Gt
                }
            }
            '&' => {
                self.advance();
                if self.peek() == Some('&') {
                    self.advance();
                    TokenKind::And
                } else {
                    return Err(self.error("unexpected '&', expected '&&'"));
                }
            }
            '|' => {
                self.advance();
                if self.peek() == Some('|') {
                    self.advance();
                    TokenKind::Or
                } else {
                    TokenKind::Pipe
                }
            }
            '@' => { self.advance(); TokenKind::At }
            '?' => { self.advance(); TokenKind::Question }
            '"' => self.read_string(line, col, offset)?,
            '\n' => {
                self.advance();
                TokenKind::Newline
            }
            '0'..='9' => self.read_number(line, col, offset)?,
            c if c.is_alphabetic() => self.read_ident(line, col, offset),
            _ => return Err(self.error(&format!("unexpected character '{}'", c))),
        };

        Ok(Token::new(kind, line, col, offset))
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(c) if c == ' ' || c == '\t' || c == '\r') {
                self.advance();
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
            "old" => TokenKind::Old,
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

    fn read_string(&mut self, _line: usize, _col: usize, _offset: usize) -> Result<TokenKind, LexError> {
        self.advance(); // opening quote
        let mut s = String::new();
        loop {
            let Some(c) = self.advance() else {
                return Err(self.error("unterminated string literal"));
            };
            if c == '"' {
                break;
            }
            if c == '\\' {
                let Some(esc) = self.advance() else {
                    return Err(self.error("unterminated escape sequence"));
                };
                match esc {
                    'n' => s.push('\n'),
                    't' => s.push('\t'),
                    'r' => s.push('\r'),
                    '\\' => s.push('\\'),
                    '"' => s.push('"'),
                    '0' => s.push('\0'),
                    _ => return Err(self.error(&format!("invalid escape '\\{}'", esc))),
                }
            } else {
                s.push(c);
            }
        }
        Ok(TokenKind::Str(s))
    }

    fn error(&self, msg: &str) -> LexError {
        LexError {
            message: msg.to_string(),
            line: self.line,
            col: self.col,
        }
    }
}
