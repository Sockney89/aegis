use crate::ast::*;
use crate::token::{Token, TokenKind};

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    module_name: Option<String>,
    suppress_struct_init: bool,
    in_pattern: bool,
    nodes: NodeIdGen,
}

#[derive(Debug)]
pub struct ParseError {
    pub message: String,
    pub line: usize,
    pub col: usize,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0, module_name: None, suppress_struct_init: false, in_pattern: false, nodes: NodeIdGen::new() }
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn advance(&mut self) -> Token {
        let tok = self.tokens[self.pos].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn check(&self, kind: &TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn advance_if(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind) -> Result<Token, ParseError> {
        if self.check(kind) {
            Ok(self.advance())
        } else {
            let t = self.peek().clone();
            Err(ParseError {
                message: format!("expected {:?}, found {:?}", kind, t.kind),
                line: t.line,
                col: t.col,
            })
        }
    }

    /// The spelling of a reserved keyword token, for diagnostics when one is
    /// found where an identifier (field/variable name) is required.
    fn reserved_keyword(k: &TokenKind) -> Option<&'static str> {
        Some(match k {
            TokenKind::Struct => "struct",
            TokenKind::Impl => "impl",
            TokenKind::Fn => "fn",
            TokenKind::Loop => "loop",
            TokenKind::While => "while",
            TokenKind::Break => "break",
            TokenKind::Continue => "continue",
            TokenKind::If => "if",
            TokenKind::Else => "else",
            TokenKind::Match => "match",
            TokenKind::Let => "let",
            TokenKind::Mut => "mut",
            TokenKind::Const => "const",
            TokenKind::Requires => "requires",
            TokenKind::Ensures => "ensures",
            TokenKind::Emit => "emit",
            TokenKind::On => "on",
            TokenKind::Return => "return",
            TokenKind::Ok => "ok",
            TokenKind::Err => "err",
            TokenKind::Some => "some",
            TokenKind::None => "none",
            TokenKind::Null => "null",
            TokenKind::Import => "import",
            TokenKind::In => "in",
            TokenKind::Enum => "enum",
            TokenKind::Trait => "trait",
            TokenKind::For => "for",
            TokenKind::Pub => "pub",
            TokenKind::Extern => "extern",
            TokenKind::After => "after",
            _ => return None,
        })
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, ParseError> {
        match self.peek_kind().clone() {
            TokenKind::Ident(s) => {
                self.advance();
                Ok(s)
            }
            k => {
                let t = self.peek().clone();
                let message = match Self::reserved_keyword(&k) {
                    Some(w) => format!("expected {}, found reserved keyword '{}'", what, w),
                    None => format!("expected {}, found {:?}", what, k),
                };
                Err(ParseError { message, line: t.line, col: t.col })
            }
        }
    }

    fn error(&self, msg: &str) -> ParseError {
        let t = self.peek().clone();
        ParseError { message: msg.to_string(), line: t.line, col: t.col }
    }

    fn skip_newlines(&mut self) {
        while self.advance_if(&TokenKind::Newline) {}
    }

    fn expect_stmt_end(&mut self) -> Result<(), ParseError> {
        if self.advance_if(&TokenKind::Newline) || self.advance_if(&TokenKind::Semicolon) {
            Ok(())
        } else if self.check(&TokenKind::RBrace) || self.check(&TokenKind::Eof) {
            Ok(())
        } else {
            let t = self.peek().clone();
            Err(ParseError {
                message: format!(
                    "expected end of statement (newline), found {:?}",
                    t.kind
                ),
                line: t.line,
                col: t.col,
            })
        }
    }

    pub fn parse_program(&mut self) -> Result<Program, ParseError> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            // skip doc comments (///) for now; LSP reads them from source text
            while matches!(self.peek_kind(), TokenKind::DocComment(_)) {
                self.advance();
                self.skip_newlines();
            }
            if self.check(&TokenKind::Eof) {
                break;
            }
            items.push(self.parse_item()?);
        }
        Ok(Program { items })
    }

    fn parse_item(&mut self) -> Result<Item, ParseError> {
        match self.peek_kind() {
            TokenKind::At => {
                self.advance();
                let tag = self.expect_ident("tag name")?;
                let line = self.peek().line;
                let col = self.peek().col;
                if tag == "module" {
                    let name = self.expect_ident("module name")?;
                    self.module_name = Some(name.clone());
                    Ok(Item::ModuleTag(ModuleTag { name, line, col }))
                } else if tag == "derive" {
                    // @derive(A, B) attaches to the struct that follows.
                    self.expect(&TokenKind::LParen)?;
                    let mut names = Vec::new();
                    loop {
                        names.push(self.expect_ident("derive name")?);
                        if !self.advance_if(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen)?;
                    self.skip_newlines();
                    let mut item = self.parse_item()?;
                    if let Item::Struct(ref mut s) = item {
                        for d in names {
                            s.derives.push(d);
                        }
                        Ok(item)
                    } else {
                        Err(ParseError {
                            message: String::from("@derive must precede a struct"),
                            line,
                            col,
                        })
                    }
                } else {
                    Err(ParseError {
                        message: format!("unknown tag '{}'", tag),
                        line,
                        col,
                    })
                }
            }
            TokenKind::Import => {
                self.advance();
                self.expect(&TokenKind::At)?;
                let name = self.expect_ident("module name")?;
                let t = self.peek().clone();
                Ok(Item::Import(Import { module: name, line: t.line, col: t.col }))
            }
            TokenKind::Pub => {
                // L4b: visibility modifier for structs; I6 adds `pub extern
                // struct` (the formatter prints repr_c structs as `pub extern`).
                self.advance();
                if self.check(&TokenKind::Struct) {
                    let mut item = self.parse_struct()?;
                    if let Item::Struct(ref mut s) = item {
                        s.visibility = Visibility::Public;
                    }
                    Ok(item)
                } else if self.check(&TokenKind::Extern) {
                    self.advance();
                    if self.check(&TokenKind::Struct) {
                        let mut item = self.parse_c_struct()?;
                        if let Item::Struct(ref mut s) = item {
                            s.visibility = Visibility::Public;
                        }
                        Ok(item)
                    } else {
                        let t = self.peek().clone();
                        Err(ParseError {
                            message: format!("expected 'struct' after 'pub extern', found {:?}", t.kind),
                            line: t.line,
                            col: t.col,
                        })
                    }
                } else {
                    let t = self.peek().clone();
                    Err(ParseError {
                        message: format!("expected 'struct' after 'pub', found {:?}", t.kind),
                        line: t.line,
                        col: t.col,
                    })
                }
            }
            TokenKind::Let => self.parse_global(),
            TokenKind::Struct => self.parse_struct(),
            TokenKind::Enum => self.parse_enum(),
            TokenKind::Impl => self.parse_impl(),
            TokenKind::Trait => self.parse_trait(),
            TokenKind::Const => {
                let t = self.peek().clone();
                self.advance();
                let name = self.expect_ident("const name")?;
                let ty = if self.advance_if(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(&TokenKind::Assign)?;
                let value = self.parse_expr()?;
                Ok(Item::Const(ConstDef { name, ty, value, line: t.line, col: t.col }))
            }
            TokenKind::Ident(s) if s == "state" => self.parse_state(),
            // L5b: `actor Name { ... }` declares an actor type (a struct that
            // can be spawned into independent instances).
            TokenKind::Ident(s) if s == "actor" => self.parse_actor(),
            // I6: `extern struct Name { ... }` declares a C-layout struct; the
            // plain `extern "C" fn` form follows (lookahead on `struct`).
            TokenKind::Extern => {
                self.advance(); // 'extern'
                if self.check(&TokenKind::Struct) {
                    self.parse_c_struct()
                } else {
                    self.parse_extern_fn_after_extern()
                }
            }
            // I8: `export fn name(...) -> Ret { body }` â€” a top-level function
            // with an exact C symbol name, callable from an embedding host.
            TokenKind::Ident(s) if s == "export" => self.parse_export_fn(),
            k => {
                let t = self.peek().clone();
                Err(ParseError {
                    message: format!("unexpected item start {:?}", k),
                    line: t.line,
                    col: t.col,
                })
            }
        }
    }

    fn parse_global(&mut self) -> Result<Item, ParseError> {
        let t = self.peek().clone();
        self.advance(); // let
        let mutable = if self.check(&TokenKind::Mut) {
            self.advance();
            true
        } else {
            false
        };
        let name = self.expect_ident("global name")?;
        let ty = if self.advance_if(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let value = if self.advance_if(&TokenKind::Assign) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        Ok(Item::Global(GlobalDef { name, mutable, ty, value, line: t.line, col: t.col }))
    }

    fn parse_struct(&mut self) -> Result<Item, ParseError> {
        let t = self.expect(&TokenKind::Struct)?;
        self.parse_struct_like(t.line, t.col, false)
    }

    /// L5b: `actor Name { ... }` â€” same declaration as a struct plus the actor
    /// marker, so the type can be `spawn`ed into independent instances.
    fn parse_actor(&mut self) -> Result<Item, ParseError> {
        let t = self.peek().clone();
        self.advance(); // 'actor'
        self.parse_struct_like(t.line, t.col, true)
    }

    fn parse_struct_like(
        &mut self,
        line: usize,
        col: usize,
        is_actor: bool,
    ) -> Result<Item, ParseError> {
        let name = self.expect_ident("struct name")?;
        let ty_params = self.parse_ty_params()?;
        self.expect(&TokenKind::LBrace)?;
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            fields.push(self.parse_field()?);
            if self.advance_if(&TokenKind::Comma) {
                continue;
            }
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Item::Struct(StructDef { 
            name, 
            ty_params, 
            fields, 
            line, 
            col,
            visibility: Visibility::Private,
            is_actor,
            repr_c: false,
            derives: Vec::new(),
        }))
    }

    fn parse_field(&mut self) -> Result<Field, ParseError> {
        // L4b: parse optional visibility modifier
        let visibility = if self.advance_if(&TokenKind::Pub) {
            Visibility::Public
        } else {
            Visibility::Private
        };
        let mutable = self.advance_if(&TokenKind::Mut);
        let name = self.expect_ident("field name")?;
        self.expect(&TokenKind::Colon)?;
        let ty = self.parse_type()?;
        Ok(Field { name, ty, mutable, visibility })
    }

    fn parse_extern_fn_after_extern(&mut self) -> Result<Item, ParseError> {
        let t = self.peek().clone();
        self.expect(&TokenKind::Str("C".to_string()))?;
        self.expect(&TokenKind::Fn)?;
        let name = self.expect_ident("function name")?;
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RParen) {
                break;
            }
            params.push(self.parse_param()?);
            if !self.advance_if(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        let ret_ty = if self.advance_if(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        Ok(Item::ExternFn(ExternFnDef { name, params, ret_ty, line: t.line, col: t.col }))
    }

    /// I6: `extern struct Name { f: T, ... }` â€” the `struct` token is already
    /// the current token. Declares a C-layout struct whose fields are plain C
    /// data (scalars, handles, nested extern structs); field modifiers are
    /// rejected in semantic so the layout stays a clean `repr(C)` shape.
    fn parse_c_struct(&mut self) -> Result<Item, ParseError> {
        let t = self.expect(&TokenKind::Struct)?;
        let name = self.expect_ident("struct name")?;
        self.expect(&TokenKind::LBrace)?;
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            fields.push(self.parse_field()?);
            if self.advance_if(&TokenKind::Comma) {
                continue;
            }
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Item::Struct(StructDef {
            name,
            ty_params: Vec::new(),
            fields,
            line: t.line,
            col: t.col,
            visibility: Visibility::Public,
            is_actor: false,
            repr_c: true,
            derives: Vec::new(),
        }))
    }

    /// I8: `export fn name(params) -> Ret { body }`. Params/returns reuse the
    /// same grammar as methods; v1 restricts them to C-marshalable scalars at
    /// the semantic stage.
    fn parse_export_fn(&mut self) -> Result<Item, ParseError> {
        let first = self.peek().clone();
        self.advance(); // 'export'
        self.expect(&TokenKind::Fn)?;
        let name = self.expect_ident("function name")?;
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RParen) {
                break;
            }
            params.push(self.parse_param()?);
            if !self.advance_if(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        let ret_ty = if self.advance_if(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace)?;
        let body = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        Ok(Item::ExportFn(ExportFnDef { name, params, ret_ty, body, line: first.line, col: first.col }))
    }

    fn parse_state(&mut self) -> Result<Item, ParseError> {
        let first = self.peek().clone();
        let t = self.expect_ident("state")?;
        if t != "state" {
            return Err(ParseError {
                message: format!("expected 'state', found '{}'", t),
                line: self.peek().line,
                col: self.peek().col,
            });
        }
        let name = self.expect_ident("state name")?;
        self.expect(&TokenKind::LBrace)?;
        let mut variants = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let v = self.expect_ident("state variant")?;
            variants.push(v);
            if self.advance_if(&TokenKind::Comma) {
                continue;
            }
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Item::State(StateDef { name, variants, line: first.line, col: first.col }))
    }

    /// L7: `enum Name { V0(T, ...), V1, ... }` â€” a user sum type. Variants with
    /// a parenthesized field list carry payloads; others are unit variants.
    fn parse_enum(&mut self) -> Result<Item, ParseError> {
        let first = self.peek().clone();
        self.expect(&TokenKind::Enum)?;
        let name = self.expect_ident("enum name")?;
        self.expect(&TokenKind::LBrace)?;
        let mut variants = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let vname = self.expect_ident("variant name")?;
            let fields = if self.advance_if(&TokenKind::LParen) {
                let mut fields = Vec::new();
                if !self.check(&TokenKind::RParen) {
                    fields.push(self.parse_type()?);
                    while self.advance_if(&TokenKind::Comma) {
                        fields.push(self.parse_type()?);
                    }
                }
                self.expect(&TokenKind::RParen)?;
                fields
            } else {
                Vec::new()
            };
            variants.push(EnumVariant { name: vname, fields });
            if self.advance_if(&TokenKind::Comma) {
                continue;
            }
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Item::Enum(EnumDef { name, variants, line: first.line, col: first.col }))
    }

    fn parse_impl(&mut self) -> Result<Item, ParseError> {
        let t = self.expect(&TokenKind::Impl)?;
        let mut first = self.expect_ident("impl target")?;
        // L4a: `impl Sink[Int] for Stack` â€” a trait instantiated with concrete
        // type arguments; the args ride inside the trait name string.
        if self.check(&TokenKind::LBracket) {
            first = self.parse_type_args_suffix(&first)?;
        }
        let (trait_name, target) = if self.advance_if(&TokenKind::For) {
            let mut target = self.expect_ident("struct name after 'for'")?;
            if self.check(&TokenKind::LBracket) {
                target = self.parse_type_args_suffix(&target)?;
            }
            (Some(first), target)
        } else {
            (None, first)
        };
        let state = if self.advance_if(&TokenKind::At) {
            let sname = self.expect_ident("state name")?;
            if self.advance_if(&TokenKind::ColonColon) {
                self.expect_ident("state variant")?;
            }
            Some(sname)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace)?;
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            methods.push(self.parse_method()?);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Item::Impl(ImplDef { target, trait_name, state, methods, line: t.line, col: t.col }))
    }

    /// Parse a `[T1, T2]` type-argument suffix after a name, returning the
    /// joint name string (`Sink[Int]`, `Stack[List[Int]]`) â€” the same idiom
    /// generic structs and generic-method call sites use.
    fn parse_type_args_suffix(&mut self, name: &str) -> Result<String, ParseError> {
        self.expect(&TokenKind::LBracket)?;
        let mut type_args = Vec::new();
        loop {
            type_args.push(self.parse_type()?);
            if !self.advance_if(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBracket)?;
        let args_str = type_args
            .iter()
            .map(|t| Parser::type_to_string(t))
            .collect::<Vec<_>>()
            .join(", ");
        Ok(format!("{}[{}]", name, args_str))
    }

    /// `trait Name { fn sig ... }` â€” method declarations only, no bodies.
    fn parse_trait(&mut self) -> Result<Item, ParseError> {
        let t = self.expect(&TokenKind::Trait)?;
        let name = self.expect_ident("trait name")?;
        let ty_params = self.parse_method_ty_params()?;
        self.expect(&TokenKind::LBrace)?;
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            methods.push(self.parse_trait_method()?);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Item::Trait(TraitDef { name, ty_params, methods, line: t.line, col: t.col }))
    }

    fn parse_trait_method(&mut self) -> Result<Method, ParseError> {
        let method_id = self.nodes.fresh();
        let mut requires = None;
        let mut ensures = None;

        self.skip_newlines();
        if self.advance_if(&TokenKind::Requires) {
            requires = Some(self.parse_expr()?);
            self.skip_newlines();
        }
        if self.advance_if(&TokenKind::Ensures) {
            ensures = Some(self.parse_expr()?);
            self.skip_newlines();
        }

        let t = self.expect(&TokenKind::Fn)?;
        let name = self.expect_ident("method name")?;
        let ty_params = self.parse_method_ty_params()?;
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) {
            params.push(self.parse_param()?);
            self.advance_if(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RParen)?;

        let ret_ty = if self.advance_if(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        if self.check(&TokenKind::LBrace) {
            return Err(ParseError {
                message: format!("trait method '{}' must not have a body", name),
                line: t.line,
                col: t.col,
            });
        }
        self.advance_if(&TokenKind::Semicolon);
        self.skip_newlines();
        if !(self.check(&TokenKind::Newline)
            || self.check(&TokenKind::RBrace)
            || self.check(&TokenKind::Eof)
            || self.check(&TokenKind::Fn)
            || self.check(&TokenKind::Requires)
            || self.check(&TokenKind::Ensures))
        {
            let pt = self.peek().clone();
            return Err(ParseError {
                message: format!(
                    "expected end of trait method '{}' declaration, found {:?}",
                    name, pt.kind
                ),
                line: pt.line,
                col: pt.col,
            });
        }

        Ok(Method { id: method_id, name, ty_params, params, ret_ty, body: Vec::new(), requires, ensures, line: t.line, col: t.col })
    }

    fn parse_method(&mut self) -> Result<Method, ParseError> {
        let method_id = self.nodes.fresh();
        let mut requires = None;
        let mut ensures = None;

        self.skip_newlines();
        if self.advance_if(&TokenKind::Requires) {
            requires = Some(self.parse_expr()?);
            self.skip_newlines();
        }
        if self.advance_if(&TokenKind::Ensures) {
            ensures = Some(self.parse_expr()?);
            self.skip_newlines();
        }

        let t = self.expect(&TokenKind::Fn)?;
        let name = self.expect_ident("method name")?;
        let ty_params = self.parse_method_ty_params()?;
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) {
            params.push(self.parse_param()?);
            self.advance_if(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RParen)?;

        let ret_ty = if self.advance_if(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };

        self.expect(&TokenKind::LBrace)?;
        let body = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;

        Ok(Method { id: method_id, name, ty_params, params, ret_ty, body, requires, ensures, line: t.line, col: t.col })
    }

    /// Parse type parameters with optional bounds: `[T: Trait1 + Trait2, U]`.
    /// Returns empty vec when no bracket clause is present.
    fn parse_method_ty_params(&mut self) -> Result<Vec<TyParam>, ParseError> {
        if !self.check(&TokenKind::LBracket) {
            return Ok(Vec::new());
        }
        self.advance();
        let params = self.parse_ty_params_inner()?;
        self.expect(&TokenKind::RBracket)?;
        Ok(params)
    }

    /// Parse type parameters with required brackets (for structs/traits).
    fn parse_ty_params(&mut self) -> Result<Vec<TyParam>, ParseError> {
        if !self.advance_if(&TokenKind::LBracket) {
            return Ok(Vec::new());
        }
        let params = self.parse_ty_params_inner()?;
        self.expect(&TokenKind::RBracket)?;
        Ok(params)
    }

    /// Parse the inner part of type parameters: `T: Trait1 + Trait2, U: Other`.
    fn parse_ty_params_inner(&mut self) -> Result<Vec<TyParam>, ParseError> {
        let mut ty_params = Vec::new();
        while !self.check(&TokenKind::RBracket) {
            let name = self.expect_ident("type parameter")?;
            let mut bounds = Vec::new();
            if self.advance_if(&TokenKind::Colon) {
                bounds.push(self.expect_ident("trait bound")?);
                while self.advance_if(&TokenKind::Plus) {
                    bounds.push(self.expect_ident("trait bound")?);
                }
            }
            ty_params.push(TyParam { name, bounds });
            if !self.advance_if(&TokenKind::Comma) {
                break;
            }
        }
        Ok(ty_params)
    }

    fn parse_param(&mut self) -> Result<Param, ParseError> {
        let is_mut = self.advance_if(&TokenKind::Mut);
        // I3: `out name: T` â€” only meaningful on extern params, validated in
        // semantic. Context-sensitive: `out` followed by an ident is the
        // marker, so a param *named* `out` (`out: Int`) still parses.
        let is_out = matches!(self.peek_kind(), TokenKind::Ident(w) if w == "out")
            && matches!(
                self.tokens[(self.pos + 1).min(self.tokens.len() - 1)].kind,
                TokenKind::Ident(_)
            );
        if is_out {
            self.advance();
        }
        let _t = self.peek().clone();
        let name = self.expect_ident("parameter name")?;
        if name == "self" && !self.check(&TokenKind::Colon) {
            // implicit self receiver, type is the impl target
            return Ok(Param { name, ty: Type::Named("Self".to_string()), is_mut, is_out });
        }
        self.expect(&TokenKind::Colon)?;
        let ty = self.parse_type()?;
        Ok(Param { name, ty, is_mut, is_out })
    }

    fn parse_type(&mut self) -> Result<Type, ParseError> {
        let t = self.peek().clone();
        // Trait reference type: &TraitName
        if self.check(&TokenKind::Ampersand) {
            self.advance();
            let name = self.expect_ident("trait name")?;
            return Ok(Type::TraitRef(name));
        }
        // Function type: fn(A, B) -> R
        if self.check(&TokenKind::Fn) {
            self.advance();
            self.expect(&TokenKind::LParen)?;
            let mut arg_tys = Vec::new();
            while !self.check(&TokenKind::RParen) {
                arg_tys.push(self.parse_type()?);
                self.advance_if(&TokenKind::Comma);
            }
            self.expect(&TokenKind::RParen)?;
            self.expect(&TokenKind::Arrow)?;
            let ret = self.parse_type()?;
            return Ok(Type::Func(arg_tys, Box::new(ret)));
        }
        let base = match t.kind {
            TokenKind::Ident(s) => {
                self.advance();
                s
            }
            k => {
                return Err(ParseError {
                    message: format!("expected type, found {:?}", k),
                    line: t.line,
                    col: t.col,
                })
            }
        };

        // Generic suffix: [T] or [K, V] or [T1, T2, ...]
        if self.advance_if(&TokenKind::LBracket) {
            let mut type_args = Vec::new();
            loop {
                type_args.push(self.parse_type()?);
                if !self.advance_if(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBracket)?;
            
            // Built-in generics
            match (base.as_str(), type_args.len()) {
                ("Option", 1) => Ok(Type::Option(Box::new(type_args[0].clone()))),
                ("List", 1) => Ok(Type::List(Box::new(type_args[0].clone()))),
                ("Map", 2) => Ok(Type::Map(Box::new(type_args[0].clone()), Box::new(type_args[1].clone()))),
                ("Result", 2) => Ok(Type::Result(Box::new(type_args[0].clone()), Box::new(type_args[1].clone()))),
                // I2: `Handle[Tag]` - the tag is a phantom name, so it is kept
                // as written rather than resolved as a type. A builtin type
                // name is a mistake (`Handle[Int]`), not a tag.
                ("Handle", 1) => match &type_args[0] {
                    Type::Named(tag) if crate::symbols::BUILTIN_TYPES.contains(&tag.as_str()) => {
                        let msg = format!(
                            "Handle requires a name tag, got builtin type {}",
                            Self::type_to_string(&type_args[0])
                        );
                        Err(self.error(&msg))
                    }
                    Type::Named(tag) => Ok(Type::Handle(tag.clone())),
                    other => {
                        let msg = format!(
                            "Handle requires a name tag, got {}",
                            Self::type_to_string(other)
                        );
                        Err(self.error(&msg))
                    }
                },
                ("Option", _) => Err(self.error("Option requires exactly 1 type argument")),
                ("List", _) => Err(self.error("List requires exactly 1 type argument")),
                ("Map", _) => Err(self.error("Map requires exactly 2 type arguments")),
                ("Result", _) => Err(self.error("Result requires exactly 2 type arguments")),
                ("Handle", _) => Err(self.error("Handle requires exactly 1 type argument")),
                // User-defined generics: encode as Named with full name
                _ => {
                    let args_str = type_args.iter()
                        .map(|t| Parser::type_to_string(t))
                        .collect::<Vec<_>>()
                        .join(", ");
                    Ok(Type::Named(format!("{}[{}]", base, args_str)))
                }
            }
        } else {
            Ok(Type::Named(base))
        }
    }
    
    fn type_to_string(ty: &Type) -> String {
        match ty {
            Type::Named(name) => name.clone(),
            Type::Option(inner) => format!("Option[{}]", Parser::type_to_string(inner)),
            Type::List(inner) => format!("List[{}]", Parser::type_to_string(inner)),
            Type::Map(key, val) => format!("Map[{}, {}]", Parser::type_to_string(key), Parser::type_to_string(val)),
            Type::Result(ok, err) => format!("Result[{}, {}]", Parser::type_to_string(ok), Parser::type_to_string(err)),
            Type::Func(params, ret) => {
                let params_str = params.iter()
                    .map(|p| Parser::type_to_string(p))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("fn({}) -> {}", params_str, Parser::type_to_string(ret))
            }
            Type::TraitRef(name) => format!("&{}", name),
            Type::Handle(tag) => format!("Handle[{}]", tag),
        }
    }

    fn parse_stmt_block_until_rbrace(&mut self) -> Result<Vec<Stmt>, ParseError> {
        let mut stmts = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) || self.check(&TokenKind::Eof) {
                break;
            }
            stmts.push(self.parse_stmt()?);
        }
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseError> {
        // `region` is contextual: a statement starting `region {` opens an
        // arena scope; a variable named region still parses as an expression.
        if matches!(self.peek_kind(), TokenKind::Ident(n) if n == "region") {
            let next = self.tokens[(self.pos + 1).min(self.tokens.len() - 1)].kind.clone();
            if matches!(next, TokenKind::LBrace) {
                return self.parse_region();
            }
        }
        match self.peek_kind() {
            TokenKind::Let => {
                self.advance();
                let mutable = self.advance_if(&TokenKind::Mut);
                let t = self.peek().clone();
                let id = self.nodes.fresh();
                let name = self.expect_ident("variable name")?;
                let ty = if self.advance_if(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(&TokenKind::Assign)?;
                let value = self.parse_expr()?;
                self.expect_stmt_end()?;
                Ok(Stmt::Let(LetStmt { id, mutable, name, ty, value, line: t.line, col: t.col }))
            }
            TokenKind::Return => {
                let t = self.peek().clone();
                self.advance();
                let value = if self.check(&TokenKind::Newline) || self.check(&TokenKind::RBrace) || self.check(&TokenKind::Eof) {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                self.expect_stmt_end()?;
                Ok(Stmt::Return(value, self.nodes.fresh(), t.line, t.col))
            }
            TokenKind::Emit => {
                let t = self.peek().clone();
                let id = self.nodes.fresh();
                self.advance();
                let event = self.parse_expr()?;
                // L5: optional delay for scheduled events
                let delay = if self.advance_if(&TokenKind::After) {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                self.expect_stmt_end()?;
                Ok(Stmt::Emit(EmitStmt { id, event, delay, line: t.line, col: t.col }))
            }
            TokenKind::On => self.parse_on(),
            TokenKind::Loop => self.parse_loop(),
            TokenKind::While => {
                // `while cond { body }` desugars to `loop { if !cond { break } body }`
                let t = self.peek().clone();
                let id = self.nodes.fresh();
                self.expect(&TokenKind::While)?;
                let cond = self.parse_head_expr()?;
                self.expect(&TokenKind::LBrace)?;
                let mut body = self.parse_stmt_block_until_rbrace()?;
                self.expect(&TokenKind::RBrace)?;
                let guard = Stmt::If(crate::ast::IfStmt {
                    id: self.nodes.fresh(),
                    condition: Expr::Unary(UnaryOp::Not, Box::new(cond)),
                    then_body: vec![Stmt::Break],
                    else_body: None,
                    line: t.line,
                    col: t.col,
                });
                body.insert(0, guard);
                Ok(Stmt::Loop(LoopStmt {
                    id,
                    item: None,
                    pair: None,
                    iterable: None,
                    body,
                    line: t.line,
                    col: t.col,
                }))
            }
            TokenKind::If => self.parse_if(),
            TokenKind::Match => self.parse_match(),
            TokenKind::Break => {
                let _t = self.peek().clone();
                self.advance();
                self.expect_stmt_end()?;
                Ok(Stmt::Break)
            }
            TokenKind::Continue => {
                let _t = self.peek().clone();
                self.advance();
                self.expect_stmt_end()?;
                Ok(Stmt::Continue)
            }
            _ => self.parse_expr_stmt(),
        }
    }

    fn parse_region(&mut self) -> Result<Stmt, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.advance();
        self.expect(&TokenKind::LBrace)?;
        let body = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        Ok(Stmt::Region(crate::ast::RegionStmt { id, body, line: t.line, col: t.col }))
    }

    fn parse_on(&mut self) -> Result<Stmt, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.expect(&TokenKind::On)?;
        let name = self.expect_ident("event name")?;
        let event = Expr::Ident(name);
        let mut params = Vec::new();
        // `on Event(...)` may declare typed payload params; bare `on Event` has none
        if self.advance_if(&TokenKind::LParen) {
            if !self.check(&TokenKind::RParen) {
                loop {
                    params.push(self.parse_param()?);
                    if !self.advance_if(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen)?;
        }
        self.expect(&TokenKind::LBrace)?;
        let body = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        Ok(Stmt::On(OnStmt { id, event, params, body, line: t.line, col: t.col }))
    }

    fn parse_loop(&mut self) -> Result<Stmt, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.expect(&TokenKind::Loop)?;
        // `loop (k, v) in map { }` â€” bind a map entry's key and value.
        if self.check(&TokenKind::LParen) {
            self.advance();
            let k = self.expect_ident("map key binding")?;
            self.expect(&TokenKind::Comma)?;
            let v = self.expect_ident("map value binding")?;
            self.expect(&TokenKind::RParen)?;
            if !self.advance_if(&TokenKind::In) {
                let e = self.peek().clone();
                return Err(ParseError {
                    message: format!("expected 'in' after '(k, v)' loop binding, found {:?}", e.kind),
                    line: e.line,
                    col: e.col,
                });
            }
            self.suppress_struct_init = true;
            let iterable = self.parse_expr();
            self.suppress_struct_init = false;
            let iterable = iterable?;
            self.expect(&TokenKind::LBrace)?;
            let body = self.parse_stmt_block_until_rbrace()?;
            self.expect(&TokenKind::RBrace)?;
            return Ok(Stmt::Loop(LoopStmt {
                id,
                item: None,
                pair: Some((k, v)),
                iterable: Some(iterable),
                body,
                line: t.line,
                col: t.col,
            }));
        }
        // loop item in items { }
        if let TokenKind::Ident(item) = self.peek_kind().clone() {
            let save = self.pos;
            self.advance();
            // Check for "item in expr"
            if self.advance_if(&TokenKind::In) {
                self.suppress_struct_init = true;
                let iterable = self.parse_expr();
                let mut iterable = match iterable {
                    Ok(v) => v,
                    Err(e) => {
                        self.suppress_struct_init = false;
                        return Err(e);
                    }
                };
                // `loop i in a..b { }` â€” a bounded integer range iterable
                if self.advance_if(&TokenKind::DotDot) {
                    let upper = self.parse_expr();
                    self.suppress_struct_init = false;
                    iterable = Expr::Range(Box::new(iterable), Box::new(upper?));
                } else {
                    self.suppress_struct_init = false;
                }
                self.expect(&TokenKind::LBrace)?;
                let body = self.parse_stmt_block_until_rbrace()?;
                self.expect(&TokenKind::RBrace)?;
                return Ok(Stmt::Loop(LoopStmt {
                    id,
                    item: Some(item),
                    pair: None,
                    iterable: Some(iterable),
                    body,
                    line: t.line,
                    col: t.col,
                }));
            }
            self.pos = save; // not an iteration loop, rewind
        }
        // infinite loop
        self.expect(&TokenKind::LBrace)?;
        let body = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        Ok(Stmt::Loop(LoopStmt { id, item: None, pair: None, iterable: None, body, line: t.line, col: t.col }))
    }

    fn parse_if(&mut self) -> Result<Stmt, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.expect(&TokenKind::If)?;
        let condition = self.parse_head_expr()?;
        self.expect(&TokenKind::LBrace)?;
        let then_body = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        let else_body = if self.check(&TokenKind::Newline) {
            let save = self.pos;
            self.skip_newlines();
            if self.advance_if(&TokenKind::Else) {
                self.skip_newlines();
                Some(self.parse_else_body()?)
            } else {
                self.pos = save;
                None
            }
        } else if self.advance_if(&TokenKind::Else) {
            Some(self.parse_else_body()?)
        } else {
            None
        };
        Ok(Stmt::If(IfStmt { id, condition, then_body, else_body, line: t.line, col: t.col }))
    }

    /// Parse the tail of an `else`: either `else if ...` (desugared to a single
    /// nested `Stmt::If`) or an `else { ... }` block.
    fn parse_else_body(&mut self) -> Result<Vec<Stmt>, ParseError> {
        if self.check(&TokenKind::If) {
            return Ok(vec![self.parse_if()?]);
        }
        self.expect(&TokenKind::LBrace)?;
        let b = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        Ok(b)
    }

    /// `if cond { ... } else { ... }` in value position. The else branch is
    /// mandatory: a value-producing if must be total.
    fn parse_if_expr(&mut self) -> Result<Expr, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.expect(&TokenKind::If)?;
        let condition = self.parse_head_expr()?;
        self.expect(&TokenKind::LBrace)?;
        let then_body = self.parse_stmt_block_until_rbrace()?;
        self.expect(&TokenKind::RBrace)?;
        self.skip_newlines();
        if !self.check(&TokenKind::Else) {
            let at = self.peek().clone();
            return Err(ParseError {
                message: String::from("an 'if' used as a value needs an 'else' branch"),
                line: at.line,
                col: at.col,
            });
        }
        self.advance();
        self.skip_newlines();
        let else_body = if self.check(&TokenKind::If) {
            let nested = self.parse_if_expr()?;
            vec![Stmt::Expr(nested, self.nodes.fresh(), t.line, t.col)]
        } else {
            self.expect(&TokenKind::LBrace)?;
            let b = self.parse_stmt_block_until_rbrace()?;
            self.expect(&TokenKind::RBrace)?;
            b
        };
        Ok(Expr::If(Box::new(IfExpr {
            id,
            condition,
            then_body,
            else_body,
            line: t.line,
            col: t.col,
        })))
    }

    fn parse_match(&mut self) -> Result<Stmt, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.expect(&TokenKind::Match)?;
        let value = self.parse_head_expr()?;
        self.expect(&TokenKind::LBrace)?;
        let mut arms = Vec::new();
        self.skip_newlines();
        while !self.check(&TokenKind::RBrace) {
            let pattern = self.parse_pattern()?;
            let mut or_patterns = Vec::new();
            while self.advance_if(&TokenKind::Pipe) {
                self.skip_newlines();
                or_patterns.push(self.parse_pattern()?);
            }
            // L7: `pat if <expr> =>` â€” an optional guard. The guard is a full
            // expression (it may reference the arm's bindings).
            let guard = if self.check(&TokenKind::If) {
                self.advance();
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::Arrow)?;
            self.expect(&TokenKind::LBrace)?;
            let body = self.parse_stmt_block_until_rbrace()?;
            self.expect(&TokenKind::RBrace)?;
            arms.push(MatchArm { pattern, or_patterns, guard, body });
            self.skip_newlines();
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Stmt::Match(MatchStmt { id, value, arms, line: t.line, col: t.col }))
    }

    /// `match value { pat => expr, ... }` in expression position. An arm body
    /// is a single expression, or a `{ ... }` value block; optional commas
    /// separate arms, and newlines are skipped between them.
    fn parse_match_expr(&mut self) -> Result<Expr, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.expect(&TokenKind::Match)?;
        let value = self.parse_head_expr()?;
        self.expect(&TokenKind::LBrace)?;
        let mut arms = Vec::new();
        self.skip_newlines();
        while !self.check(&TokenKind::RBrace) {
            let pattern = self.parse_pattern()?;
            let mut or_patterns = Vec::new();
            while self.advance_if(&TokenKind::Pipe) {
                self.skip_newlines();
                or_patterns.push(self.parse_pattern()?);
            }
            let guard = if self.check(&TokenKind::If) {
                self.advance();
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::Arrow)?;
            let body = if self.check(&TokenKind::LBrace) {
                // `=> { ... }` is a value block: a bare brace after an arrow
                // is never a map literal (parenthesize one to use it here).
                let bt = self.peek().clone();
                self.advance();
                let stmts = self.parse_stmt_block_until_rbrace()?;
                self.expect(&TokenKind::RBrace)?;
                Expr::Block(Box::new(BlockExpr {
                    id: self.nodes.fresh(),
                    stmts,
                    line: bt.line,
                    col: bt.col,
                }))
            } else {
                self.parse_expr()?
            };
            arms.push(MatchExprArm { pattern, or_patterns, guard, body });
            self.advance_if(&TokenKind::Comma);
            self.skip_newlines();
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(Expr::Match(Box::new(MatchExpr {
            id,
            value,
            arms,
            line: t.line,
            col: t.col,
        })))
    }

    /// A single match pattern. `_` (Underscore) is the wildcard catch-all,
    /// represented as the binding-ident "_" (never referenced by name).
    /// L7: `lo..hi` range patterns are allowed, as is any literal path.
    /// The pattern expression stops below bitwise-or so a bare `|` is always
    /// an arm-level alternative, consumed by the caller's or_patterns loop.
    fn parse_pattern(&mut self) -> Result<Expr, ParseError> {
        if self.check(&TokenKind::Underscore) {
            self.advance();
            return Ok(Expr::Ident("_".to_string()));
        }
        // L7 nested: inside a pattern a `Variant(...)` payload parses its
        // arguments as patterns too, so `Outer::A(Inner::B(x))` and a `_`
        // wildcard payload (`Kind::Pair(_)`) are legal. The flag is only live
        // while a pattern's own call arguments are being parsed â€” see the
        // LParen branch of the postfix chain.
        self.in_pattern = true;
        let mut pat = self.parse_bxor()?;
        self.in_pattern = false;
        if self.advance_if(&TokenKind::DotDot) {
            let upper = self.parse_expr()?;
            pat = Expr::Range(Box::new(pat), Box::new(upper));
        }
        Ok(pat)
    }

    fn parse_expr_stmt(&mut self) -> Result<Stmt, ParseError> {
        let t = self.peek().clone();
        let expr = self.parse_expr()?;
        // transition(...) is expr; assignments
        match self.peek_kind() {
            TokenKind::Assign => {
                self.advance();
                let value = self.parse_expr()?;
                self.expect_stmt_end()?;
                Ok(Stmt::Assign(AssignStmt { id: self.nodes.fresh(), target: expr, value, line: t.line, col: t.col }))
            }
            // compound assignment desugars to `target = target <op> value`
            kind @ (TokenKind::PlusAssign
            | TokenKind::MinusAssign
            | TokenKind::StarAssign
            | TokenKind::SlashAssign
            | TokenKind::PercentAssign
            | TokenKind::ShlAssign
            | TokenKind::ShrAssign
            | TokenKind::BandAssign
            | TokenKind::BorAssign
            | TokenKind::XorAssign) => {
                let op = match kind {
                    TokenKind::PlusAssign => BinaryOp::Add,
                    TokenKind::MinusAssign => BinaryOp::Sub,
                    TokenKind::StarAssign => BinaryOp::Mul,
                    TokenKind::SlashAssign => BinaryOp::Div,
                    TokenKind::ShlAssign => BinaryOp::Shl,
                    TokenKind::ShrAssign => BinaryOp::Shr,
                    TokenKind::BandAssign => BinaryOp::Band,
                    TokenKind::BorAssign => BinaryOp::Bor,
                    _ => BinaryOp::Bxor,
                };
                self.advance();
                let value = self.parse_expr()?;
                self.expect_stmt_end()?;
                let combined = Expr::Binary(op, Box::new(expr.clone()), Box::new(value));
                Ok(Stmt::Assign(AssignStmt { id: self.nodes.fresh(), target: expr, value: combined, line: t.line, col: t.col }))
            }
            _ => {
                self.expect_stmt_end()?;
                Ok(Stmt::Expr(expr, self.nodes.fresh(), t.line, t.col))
            }
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_or()
    }

    /// Parses a control-flow head expression (`if`/`while`/`match` scrutinee or
    /// loop iterable) where the following `{` opens a block, so a trailing
    /// `Ident` must NOT be read as a struct literal.
    fn parse_head_expr(&mut self) -> Result<Expr, ParseError> {
        self.suppress_struct_init = true;
        let r = self.parse_expr();
        self.suppress_struct_init = false;
        r
    }

    fn parse_or(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_and()?;
        while self.advance_if(&TokenKind::Or) {
            let right = self.parse_and()?;
            left = Expr::Binary(BinaryOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_bitor()?;
        while self.advance_if(&TokenKind::And) {
            let right = self.parse_bitor()?;
            left = Expr::Binary(BinaryOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_bitor(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_bxor()?;
        while self.advance_if(&TokenKind::Pipe) {
            let right = self.parse_bxor()?;
            left = Expr::Binary(BinaryOp::Bor, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_bxor(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_band()?;
        while self.advance_if(&TokenKind::Caret) {
            let right = self.parse_band()?;
            left = Expr::Binary(BinaryOp::Bxor, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_band(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_equality()?;
        while self.advance_if(&TokenKind::Ampersand) {
            let right = self.parse_equality()?;
            left = Expr::Binary(BinaryOp::Band, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_comparison()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Eq => Some(BinaryOp::Eq),
                TokenKind::NotEq => Some(BinaryOp::Ne),
                _ => None,
            };
            match op {
                Some(op) => {
                    self.advance();
                    let right = self.parse_comparison()?;
                    left = Expr::Binary(op, Box::new(left), Box::new(right));
                }
                None => break,
            }
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_shift()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Lt => Some(BinaryOp::Lt),
                TokenKind::Lte => Some(BinaryOp::Lte),
                TokenKind::Gt => Some(BinaryOp::Gt),
                TokenKind::Gte => Some(BinaryOp::Gte),
                _ => None,
            };
            match op {
                Some(op) => {
                    self.advance();
                    let right = self.parse_shift()?;
                    left = Expr::Binary(op, Box::new(left), Box::new(right));
                }
                None => break,
            }
        }
        Ok(left)
    }

    fn parse_shift(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_term()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Shl => Some(BinaryOp::Shl),
                TokenKind::Shr => Some(BinaryOp::Shr),
                _ => None,
            };
            match op {
                Some(op) => {
                    self.advance();
                    let right = self.parse_term()?;
                    left = Expr::Binary(op, Box::new(left), Box::new(right));
                }
                None => break,
            }
        }
        Ok(left)
    }

    fn parse_term(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_factor()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Plus => Some(BinaryOp::Add),
                TokenKind::Minus => Some(BinaryOp::Sub),
                _ => None,
            };
            match op {
                Some(op) => {
                    self.advance();
                    let right = self.parse_factor()?;
                    left = Expr::Binary(op, Box::new(left), Box::new(right));
                }
                None => break,
            }
        }
        Ok(left)
    }

    fn parse_factor(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Star => Some(BinaryOp::Mul),
                TokenKind::Slash => Some(BinaryOp::Div),
                TokenKind::Percent => Some(BinaryOp::Mod),
                _ => None,
            };
            match op {
                Some(op) => {
                    self.advance();
                    let right = self.parse_unary()?;
                    left = Expr::Binary(op, Box::new(left), Box::new(right));
                }
                None => break,
            }
        }
        Ok(left)
    }

    /// Payload of `some`/`ok`/`err` in prefix position: a pattern when inside
    /// a match pattern (`some(_)`, `ok(Inner::A(x))`), an expression otherwise.
    fn parse_wrapper_payload(&mut self) -> Result<Option<Box<Expr>>, ParseError> {
        if self.in_pattern {
            let prev = self.in_pattern;
            let p = (|| {
                if self.advance_if(&TokenKind::LParen) {
                    if self.check(&TokenKind::RParen) {
                        self.advance();
                        return Ok(None);
                    }
                    let p = self.parse_pattern()?;
                    self.expect(&TokenKind::RParen)?;
                    return Ok(Some(Box::new(p)));
                }
                if self.starts_expr() || self.check(&TokenKind::Underscore) {
                    return Ok(Some(Box::new(self.parse_pattern()?)));
                }
                Ok(None)
            })();
            self.in_pattern = prev;
            return p;
        }
        if self.starts_expr() {
            Ok(Some(Box::new(self.parse_unary()?)))
        } else {
            Ok(None)
        }
    }

    fn starts_expr(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::Str(_)
                | TokenKind::Bool(_)
                | TokenKind::Ident(_)
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::Minus
                | TokenKind::Not
                | TokenKind::Tilde

                | TokenKind::Ok
                | TokenKind::Err
                | TokenKind::Some
                | TokenKind::None
                | TokenKind::Null
                | TokenKind::Pipe
        )
    }

    /// `|x, y: Int| [-> Ret] expr-or-block` â€” anonymous closure.
    fn parse_lambda(&mut self) -> Result<Expr, ParseError> {
        let t = self.peek().clone();
        let id = self.nodes.fresh();
        self.expect(&TokenKind::Pipe)?;
        let mut params = Vec::new();
        if !self.check(&TokenKind::Pipe) {
            loop {
                let pname = self.expect_ident("lambda parameter")?;
                let pty = if self.advance_if(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                params.push(Param {
                    name: pname,
                    ty: pty.unwrap_or(Type::Named("Any".to_string())),
                    is_mut: false,
                    is_out: false,
                });
                if !self.advance_if(&TokenKind::Comma) {
                    break;
                }
            }
        }
        self.expect(&TokenKind::Pipe)?;
        let ret_ty = if self.advance_if(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let body = if self.check(&TokenKind::LBrace) {
            self.advance();
            let stmts = self.parse_stmt_block_until_rbrace()?;
            self.expect(&TokenKind::RBrace)?;
            LambdaBody::Block(stmts)
        } else {
            LambdaBody::Expr(Box::new(self.parse_expr()?))
        };
        Ok(Expr::Lambda(Box::new(LambdaDef { id, params, ret_ty, body, line: t.line, col: t.col })))
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        match self.peek_kind() {
            TokenKind::Minus => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary(UnaryOp::Neg, Box::new(e)))
            }
            TokenKind::Not => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary(UnaryOp::Not, Box::new(e)))
            }
            TokenKind::Tilde => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary(UnaryOp::Bnot, Box::new(e)))
            }
            TokenKind::Ampersand => {
                self.advance();
                let trait_name = self.expect_ident("trait name")?;
                self.expect(&TokenKind::LParen)?;
                let e = self.parse_expr()?;
                self.expect(&TokenKind::RParen)?;
                Ok(Expr::TraitRef(Box::new(e), trait_name))
            }
            TokenKind::Ok => {
                self.advance();
                let e = self.parse_wrapper_payload()?;
                Ok(Expr::Ok(e))
            }
            TokenKind::Err => {
                self.advance();
                let e = self.parse_wrapper_payload()?;
                Ok(Expr::Err(e))
            }
            TokenKind::Some => {
                self.advance();
                let e = self.parse_wrapper_payload()?;
                Ok(Expr::Some(e))
            }
            TokenKind::None => {
                self.advance();
                Ok(Expr::None)
            }
            // I2: `null` - only meaningful where a handle is expected; the
            // semantic pass enforces that.
            TokenKind::Null => {
                self.advance();
                Ok(Expr::Null)
            }
            TokenKind::Pipe => self.parse_lambda(),
            _ => self.parse_power(),
        }
    }

    /// L6: `a ** b` power sugar, desugared to `a.pow(b)` (right-associative:
    /// `2 ** 3 ** 2` is `2 ** (3 ** 2)`). Binding tighter than unary minus on
    /// the left (`-2 ** 2` is `-(2 ** 2)`), looser on the right so `2 ** -2`
    /// works â€” `parse_unary` is the right operand.
    fn parse_power(&mut self) -> Result<Expr, ParseError> {
        let left = self.parse_postfix()?;
        if self.advance_if(&TokenKind::StarStar) {
            let right = self.parse_unary()?;
            Ok(Expr::MethodCall(Box::new(left), "pow".to_string(), vec![right]))
        } else {
            Ok(left)
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek_kind() {
                TokenKind::Dot => {
                    self.advance();
                    let mut name = self.expect_ident("field or method name")?;
                    // L4a: generic method call `obj.m[T1, T2](...)`. Bracket
                    // clauses after a member are type args only when a call
                    // follows; otherwise this is plain field indexing.
                    if self.check(&TokenKind::LBracket) {
                        let saved_pos = self.pos;
                        self.advance();
                        let mut type_args = Vec::new();
                        let mut parse_ok = true;
                        loop {
                            match self.parse_type() {
                                Ok(ty) => type_args.push(ty),
                                Err(_) => {
                                    parse_ok = false;
                                    break;
                                }
                            }
                            if !self.advance_if(&TokenKind::Comma) {
                                break;
                            }
                        }
                        if !self.check(&TokenKind::RBracket) {
                            parse_ok = false;
                        } else {
                            self.advance();
                        }
                        if !parse_ok || !self.check(&TokenKind::LParen) {
                            self.pos = saved_pos;
                        } else {
                            let args_str = type_args
                                .iter()
                                .map(|t| Parser::type_to_string(t))
                                .collect::<Vec<_>>()
                                .join(", ");
                            name = format!("{}[{}]", name, args_str);
                        }
                    }
                    if self.check(&TokenKind::LParen) {
                        self.advance();
                        let mut args = Vec::new();
                        while !self.check(&TokenKind::RParen) {
                            args.push(self.parse_expr()?);
                            self.advance_if(&TokenKind::Comma);
                        }
                        self.expect(&TokenKind::RParen)?;
                        expr = Expr::MethodCall(Box::new(expr), name, args);
                    } else {
                        expr = Expr::Field(Box::new(expr), name);
                    }
                }
                TokenKind::LParen => {
                    self.advance();
                    // L7 nested: when this call is a match pattern, its args
                    // are patterns too â€” nested variant payloads and `_`
                    // wildcards. Force the flag for the whole arg list and
                    // restore afterwards, so a nested pattern's own exit does
                    // not leak into later args (`Kind::F(Kind::Int(m), xs)`).
                    let prev_pattern = self.in_pattern;
                    let mut args = Vec::new();
                    while !self.check(&TokenKind::RParen) {
                        if prev_pattern {
                            self.in_pattern = true;
                            args.push(self.parse_pattern()?);
                        } else {
                            args.push(self.parse_expr()?);
                        }
                        self.advance_if(&TokenKind::Comma);
                    }
                    self.expect(&TokenKind::RParen)?;
                    self.in_pattern = prev_pattern;
                    expr = Expr::Call(Box::new(expr), args);
                }
                TokenKind::LBracket => {
                    self.advance();
                    let idx = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket)?;
                    expr = Expr::Index(Box::new(expr), Box::new(idx));
                }
                TokenKind::Question => {
                    self.advance();
                    expr = Expr::Try(Box::new(expr));
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let t = self.peek().clone();
        match t.kind {
            TokenKind::Int(i) => {
                self.advance();
                Ok(Expr::Int(i))
            }
            TokenKind::Float(f) => {
                self.advance();
                Ok(Expr::Float(f))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Expr::Str(s))
            }
            TokenKind::StrPart(_) | TokenKind::InterpStart => {
                let mut parts = Vec::new();
                if let TokenKind::StrPart(first) = self.peek().kind.clone() {
                    parts.push(InterpPart::Lit(first));
                    self.advance();
                }
                loop {
                    match self.peek().kind.clone() {
                        TokenKind::InterpStart => {
                            self.advance();
                            let hole = self.parse_expr()?;
                            let spec = if let TokenKind::FormatSpec(raw) = self.peek().kind.clone() {
                                self.advance();
                                Some(self.parse_format_spec(&raw)?)
                            } else {
                                None
                            };
                            let end = self.peek().clone();
                            if end.kind != TokenKind::InterpEnd {
                                return Err(ParseError {
                                    message: format!(
                                        "expected '}}' to close interpolation, got {:?}",
                                        end.kind
                                    ),
                                    line: end.line,
                                    col: end.col,
                                });
                            }
                            self.advance();
                            parts.push(InterpPart::Expr(hole, spec));
                        }
                        TokenKind::StrPart(seg) => {
                            self.advance();
                            parts.push(InterpPart::Lit(seg));
                        }
                        _ => break,
                    }
                }
                Ok(Expr::Interp(parts))
            }
            TokenKind::Bool(b) => {
                self.advance();
                Ok(Expr::Bool(b))
            }
            TokenKind::Ident(name) => {
                self.advance();
                // Contextual keyword: `region { ... }` in value position. The
                // statement form is dispatched earlier in parse_stmt, so this
                // only fires where a value is expected.
                if name == "region"
                    && matches!(
                        self.tokens[(self.pos).min(self.tokens.len() - 1)].kind,
                        TokenKind::LBrace
                    )
                {
                    self.expect(&TokenKind::LBrace)?;
                    let body = self.parse_stmt_block_until_rbrace()?;
                    self.expect(&TokenKind::RBrace)?;
                    return Ok(Expr::Region(Box::new(RegionExpr {
                        id: self.nodes.fresh(),
                        body,
                        line: t.line,
                        col: t.col,
                    })));
                }
                // Contextual keyword: `old(expr)` is the design-by-contract
                // previous-value form, valid inside `ensures`. Everywhere else
                // `old` is an ordinary identifier.
                if name == "old"
                    && self.pos < self.tokens.len()
                    && matches!(self.tokens[self.pos].kind, TokenKind::LParen)
                {
                    self.advance(); // consume '('
                    let e = self.parse_unary()?;
                    self.expect(&TokenKind::RParen)?;
                    return Ok(Expr::Old(Box::new(e)));
                }
                // I3: `out name` â€” a call-site out argument. Context-sensitive:
                // an ident `out` directly followed by an ident is the marker
                // (`return out`, `out = x`, `out.method()` all stay idents).
                if name == "out"
                    && matches!(
                        self.tokens[(self.pos).min(self.tokens.len() - 1)].kind,
                        TokenKind::Ident(_)
                    )
                {
                    let n = self.expect_ident("variable name after 'out'")?;
                    return Ok(Expr::Out(n));
                }
                // L5b: `spawn Name { ... }` creates an independent actor
                // instance and evaluates to its actor handle.
                if name == "spawn" && !self.suppress_struct_init {
                    let sname = self.expect_ident("actor name after 'spawn'")?;
                    match self.parse_struct_init_after_name(sname.clone())? {
                        Some(init) => return Ok(Expr::Spawn(Box::new(init))),
                        None => {
                            let t = self.peek().clone();
                            return Err(ParseError {
                                message: format!(
                                    "expected struct fields after actor name '{}'",
                                    sname
                                ),
                                line: t.line,
                                col: t.col,
                            });
                        }
                    }
                }
                let save = self.pos;
                let init = if !self.suppress_struct_init {
                    self.parse_struct_init_after_name(name.clone())?
                } else {
                    // Head context (`if`/`while`/`match` heads): `Name { ... }`
                    // is a struct literal only when the braced body parses as
                    // `field: value` pairs. A `{` opening a control-flow block
                    // (or an empty `{ }` body) fails that scan, so back off and
                    // let the caller treat the ident as a plain value â€” this
                    // keeps `if flag { }` / `loop i in 0..n { }` intact while
                    // still allowing struct literals inside head call args
                    // (e.g. `if f(Point { x: 1 }) ...`).
                    match self.parse_struct_init_after_name(name.clone()) {
                        Ok(Some(Expr::StructInit(n, fields))) if !fields.is_empty() => {
                            Some(Expr::StructInit(n, fields))
                        }
                        _ => {
                            self.pos = save;
                            None
                        }
                    }
                };
                match init {
                    Some(init) => Ok(init),
                    None => {
                        // Path syntax: Module::Item or State::Variant
                        if self.advance_if(&TokenKind::ColonColon) {
                            let second = self.expect_ident("path element after '::'")?;
                            Ok(Expr::Ident(format!("{}::{}", name, second)))
                        } else {
                            Ok(Expr::Ident(name))
                        }
                    }
                }
            }
            TokenKind::LParen => {
                self.advance();
                let mut items = Vec::new();
                while !self.check(&TokenKind::RParen) {
                    items.push(self.parse_expr()?);
                    self.advance_if(&TokenKind::Comma);
                }
                self.expect(&TokenKind::RParen)?;
                if items.len() == 1 {
                    Ok(items.into_iter().next().unwrap())
                } else {
                    Ok(Expr::List(items))
                }
            }
            TokenKind::LBracket => {
                self.advance();
                let mut items = Vec::new();
                loop {
                    self.skip_newlines();
                    if self.check(&TokenKind::RBracket) {
                        break;
                    }
                    items.push(self.parse_expr()?);
                    self.advance_if(&TokenKind::Comma);
                }
                self.expect(&TokenKind::RBracket)?;
                Ok(Expr::List(items))
            }
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::If => self.parse_if_expr(),
            TokenKind::LBrace => {
                // Map literal: { key: value, ... } (empty {} is a valid map).
                // Struct inits are parsed in the Ident branch above, so a
                // bare brace here is unambiguous.
                self.advance();
                let mut kvs = Vec::new();
                loop {
                    self.skip_newlines();
                    if self.check(&TokenKind::RBrace) {
                        break;
                    }
                    let k = self.parse_expr()?;
                    self.expect(&TokenKind::Colon)?;
                    let v = self.parse_expr()?;
                    kvs.push((k, v));
                    self.advance_if(&TokenKind::Comma);
                }
                self.expect(&TokenKind::RBrace)?;
                Ok(Expr::Map(kvs))
            }
            k => Err(ParseError {
                message: format!("unexpected token {:?} in expression", k),
                line: t.line,
                col: t.col,
            }),
        }
    }

    /// After a leading identifier has been consumed, check whether the next
    /// tokens form a struct initializer: either `Name { field: value, ... }`
    /// or a generic `Name[TyArgs] { field: value, ... }` (validated with a
    /// lookahead so an index `xs[0]` is never misread). Returns `None` when
    /// no initializer follows.
    fn parse_struct_init_after_name(
        &mut self,
        name: String,
    ) -> Result<Option<Expr>, ParseError> {
        if self.check(&TokenKind::LBracket) {
            let saved_pos = self.pos;
            self.advance(); // consume [
            let mut type_args = Vec::new();
            let mut parse_ok = true;
            loop {
                match self.parse_type() {
                    Ok(ty) => type_args.push(ty),
                    Err(_) => {
                        parse_ok = false;
                        break;
                    }
                }
                if !self.advance_if(&TokenKind::Comma) {
                    break;
                }
            }
            if !self.check(&TokenKind::RBracket) {
                parse_ok = false;
            } else {
                self.advance(); // consume ]
            }
            if parse_ok && self.check(&TokenKind::LBrace) {
                let args_str = type_args
                    .iter()
                    .map(|t| Parser::type_to_string(t))
                    .collect::<Vec<_>>()
                    .join(", ");
                let full_name = format!("{}[{}]", name, args_str);
                self.advance(); // consume {
                let fields = self.parse_struct_init_fields()?;
                return Ok(Some(Expr::StructInit(full_name, fields)));
            }
            // Not a generic struct init â€” restore position
            self.pos = saved_pos;
        }
        if self.check(&TokenKind::LBrace) {
            self.advance();
            let fields = self.parse_struct_init_fields()?;
            return Ok(Some(Expr::StructInit(name, fields)));
        }
        Ok(None)
    }

    /// `{ field: value, ... }` â€” the field list of a struct or actor
    /// initializer (the `{` is already consumed).
    fn parse_struct_init_fields(&mut self) -> Result<Vec<(String, Expr)>, ParseError> {
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let fname = self.expect_ident("field name")?;
            self.expect(&TokenKind::Colon)?;
            let fval = self.parse_expr()?;
            fields.push((fname, fval));
            self.advance_if(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(fields)
    }

    /// L6: parse a format specifier `[[fill]align][width][.precision][type]`
    /// (the raw text after `{expr:`). The lexer already captured it verbatim.
    fn parse_format_spec(&self, raw: &str) -> Result<FormatSpec, ParseError> {
        let s: Vec<char> = raw.trim().chars().collect();
        let mut i = 0usize;
        let mut fill: Option<char> = None;
        let mut align: Option<Align> = None;

        let spec_err = |msg: String| ParseError { message: msg, line: 0, col: 0 };

        // Optional alignment char, or fill+align pair.
        if i < s.len() {
            match s[i] {
                '<' => { align = Some(Align::Left); i += 1; }
                '>' => { align = Some(Align::Right); i += 1; }
                '^' => { align = Some(Align::Center); i += 1; }
                _ => {
                    if i + 1 < s.len() {
                        match s[i + 1] {
                            '<' => { fill = Some(s[i]); align = Some(Align::Left); i += 2; }
                            '>' => { fill = Some(s[i]); align = Some(Align::Right); i += 2; }
                            '^' => { fill = Some(s[i]); align = Some(Align::Center); i += 2; }
                            _ => {}
                        }
                    }
                }
            }
        }

        // width digits (a leading '0' with more digits = zero fill)
        let wstart = i;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
        let width_str: String = s[wstart..i].iter().collect();
        let zero_pad = width_str.starts_with('0') && width_str.len() > 1;
        let width: Option<i64> = if width_str.is_empty() {
            None
        } else {
            Some(width_str.parse().map_err(|_| spec_err(format!("invalid format specifier '{}'", raw.trim())))?)
        };

        // precision
        let mut precision: Option<i64> = None;
        if i < s.len() && s[i] == '.' {
            i += 1;
            let pstart = i;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            let prec_str: String = s[pstart..i].iter().collect();
            precision = Some(prec_str.parse().map_err(|_| spec_err(format!("invalid format specifier '{}'", raw.trim())))?);
        }

        // type
        let mut ty = SpecType::G;
        if i < s.len() {
            ty = match s[i] {
                'f' => SpecType::F,
                'd' => SpecType::D,
                's' => SpecType::S,
                'g' => SpecType::G,
                t => {
                    return Err(spec_err(format!(
                        "unsupported format type '{}' in '{:?}'",
                        t,
                        raw.trim()
                    )))
                }
            };
            i += 1;
        }
        if i != s.len() {
            return Err(spec_err(format!("invalid format specifier '{}'", raw.trim())));
        }

        if zero_pad {
            fill = Some('0');
            if align.is_none() {
                align = Some(Align::Right);
            }
        }
        Ok(FormatSpec { fill, align, width, precision, ty })
    }
}
