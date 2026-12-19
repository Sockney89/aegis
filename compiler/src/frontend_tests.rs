use crate::ast::TyParam;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::token::TokenKind;

fn parse_source(src: &str) -> crate::ast::Program {
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    parser.parse_program().expect("parsing failed")
}

fn lex_source(src: &str) -> Vec<TokenKind> {
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    tokens.into_iter().map(|t| t.kind).collect()
}

#[test]
fn lexes_keywords_and_symbols() {
    let kinds = lex_source("@module foo\n");
    assert!(kinds.contains(&TokenKind::At));
    assert!(kinds.contains(&TokenKind::Ident("foo".to_string())));
    assert!(kinds.contains(&TokenKind::Newline));
}

#[test]
fn lexes_numbers() {
    let kinds = lex_source("42 3.14\n");
    assert!(kinds.contains(&TokenKind::Int(42)));
    assert!(kinds.contains(&TokenKind::Float(3.14)));
}

#[test]
fn lexes_arrow_and_paths() {
    let kinds = lex_source("a -> b OrderState::Pending\n");
    assert!(kinds.contains(&TokenKind::Arrow));
    assert!(kinds.contains(&TokenKind::ColonColon));
}

#[test]
fn lexes_comments() {
    let kinds = lex_source("// line comment\n/* block\ncomment */ fn\n");
    assert!(kinds.contains(&TokenKind::Fn));
}

#[test]
fn rejects_unknown_character() {
    let mut lexer = Lexer::new("@");
    assert!(lexer.tokenize().is_ok());
    let mut lexer2 = Lexer::new("$");
    assert!(lexer2.tokenize().is_err());
}

#[test]
fn parses_module_and_state() {
    let program = parse_source("@module app\nstate Color { Red, Green, Blue }\n");
    assert_eq!(program.items.len(), 2);
}

#[test]
fn parses_struct_with_mutable_field() {
    let program = parse_source("struct Point { mut x: Int, y: Int }\n");
    let crate::ast::Item::Struct(s) = &program.items[0] else {
        panic!("expected struct");
    };
    assert_eq!(s.fields.len(), 2);
    assert!(s.fields[0].mutable);
}

#[test]
fn parses_impl_with_contracts() {
    let program = parse_source(
        "struct Acct { mut balance: Int }\n\
         impl Acct {\n\
             requires amount > 0\n\
             ensures self.balance == old(self.balance) + amount\n\
             fn deposit(mut self, amount: Int) -> Result[Empty, Error] {\n\
                 self.balance = self.balance + amount\n\
                 return ok\n\
             }\n\
         }\n",
    );
    assert_eq!(program.items.len(), 2);
    let crate::ast::Item::Impl(imp) = &program.items[1] else {
        panic!("expected impl");
    };
    let m = &imp.methods[0];
    assert_eq!(m.name, "deposit");
    assert!(m.requires.is_some());
    assert!(m.ensures.is_some());
    assert_eq!(m.params[0].name, "self");
    assert!(m.params[0].is_mut);
}

#[test]
fn parses_state_gated_impl() {
    let program =
        parse_source("impl Order @ OrderState { fn ship(mut self) { self.transition(OrderState::Shipped) } }\n");
    let crate::ast::Item::Impl(imp) = &program.items[0] else {
        panic!("expected impl");
    };
    assert_eq!(imp.state.as_deref(), Some("OrderState"));
}

#[test]
fn parses_event_emit_and_on() {
    let program = parse_source(
        "impl Machine {\n\
             fn run(mut self) {\n\
                 emit Started(self)\n\
                 on Started(self) { }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else {
        panic!("expected impl");
    };
    let body = &imp.methods[0].body;
    assert!(matches!(body[0], crate::ast::Stmt::Emit(_)));
    assert!(matches!(body[1], crate::ast::Stmt::On(_)));
}

#[test]
fn parses_on_with_typed_payload_params() {
    let program = parse_source(
        "impl Machine {\n\
             fn run(mut self) {\n\
                 emit Scored(7)\n\
                 on Scored(amount: Int) {\n\
                     let x = amount\n\
                 }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else {
        panic!("expected impl");
    };
    let crate::ast::Stmt::On(on) = &imp.methods[0].body[1] else {
        panic!("expected on stmt");
    };
    assert_eq!(on.params.len(), 1);
    assert_eq!(on.params[0].name, "amount");
    assert!(matches!(on.params[0].ty, crate::ast::Type::Named(ref n) if n == "Int"));
}

#[test]
fn parses_loop_variants() {
    let program = parse_source(
        "impl S {\n\
             fn a(mut self) {\n\
                 loop { break }\n\
             }\n\
             fn b(mut self) {\n\
                 loop item in items { continue }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else {
        panic!("expected impl");
    };
    assert!(matches!(&imp.methods[0].body[0], crate::ast::Stmt::Loop(l) if l.item.is_none()));
    assert!(matches!(&imp.methods[1].body[0], crate::ast::Stmt::Loop(l) if l.item.as_deref() == Some("item")));
}

#[test]
fn parses_generic_method_def_and_bracketed_call() {
    let program = parse_source(
        "impl Util {\n\
             fn identity[T](self, x: T) -> T {\n\
                 return x\n\
             }\n\
             fn make[T](self, a: T, b: T) -> List[T] {\n\
                 return [a, b]\n\
             }\n\
         }\n\
         impl S {\n\
             fn f(mut self) {\n\
                 let u = Util {}\n\
                 let r = u.identity[Int](42)\n\
                 let xs = u.make[String](\"a\", \"b\")\n\
                 let f = xs[0]\n\
             }\n\
         }\n",
    );
    assert_eq!(program.items.len(), 2);
    let crate::ast::Item::Impl(util_impl) = &program.items[0] else {
        panic!("expected impl");
    };
    assert_eq!(util_impl.methods[0].ty_params, vec![TyParam { name: "T".to_string(), bounds: vec![] }]);
    assert_eq!(
        util_impl.methods[1].ty_params,
        vec![TyParam { name: "T".to_string(), bounds: vec![] }]
    );
    let crate::ast::Item::Impl(imp) = &program.items[1] else {
        panic!("expected impl");
    };
    let mut bracketed = Vec::new();
    for stmt in &imp.methods[0].body {
        if let crate::ast::Stmt::Let(l) = stmt {
            if let crate::ast::Expr::MethodCall(_, ref name, _) = l.value {
                bracketed.push(name.clone());
            }
        }
    }
    assert!(bracketed.iter().any(|n| n == "identity[Int]"));
    assert!(bracketed.iter().any(|n| n == "make[String]"));
}

#[test]
fn requires_semicolons_are_not_needed() {
    let program = parse_source(
        "impl S {\n\
             fn f(mut self) {\n\
                 let x = 1\n\
                 let y: Int = x + 2\n\
                 return ok\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else {
        panic!("expected impl");
    };
    assert_eq!(imp.methods[0].body.len(), 3);
}

#[test]
fn parses_match_with_arrow_arms() {
    let program = parse_source(
        "impl S {\n\
             fn f(mut self) {\n\
                 match self.kind {\n\
                     ok_val => {\n\
                     }\n\
                     err_val => {\n\
                     }\n\
                 }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else {
        panic!("expected impl");
    };
    let crate::ast::Stmt::Match(ms) = &imp.methods[0].body[0] else {
        panic!("expected match statement");
    };
    assert_eq!(ms.arms.len(), 2);
    assert!(matches!(ms.arms[0].pattern, crate::ast::Expr::Ident(_)));
}

#[test]
fn rejects_statement_on_same_line() {
    let src = "impl S { fn f(mut self) { let a = 1 let b = 2 } }\n";
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    assert!(parser.parse_program().is_err());
}

#[test]
fn parses_map_literal_with_key_value_pairs() {
    let program = parse_source(
        "impl S {\n\
             fn f(mut self) {\n\
                 let m = {\"a\": 1, \"b\": 2}\n\
                 let empty = {}\n\
                 let n = m[\"a\"]\n\
                 let len = m.length()\n\
                 let hit = m.contains(\"b\")\n\
                 let next = m.insert(\"c\", 3)\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else {
        panic!("expected impl");
    };
    let body = &imp.methods[0].body;
    assert!(matches!(
        &body[0],
        crate::ast::Stmt::Let(ls) if matches!(ls.value, crate::ast::Expr::Map(_))
    ));
    assert!(matches!(
        &body[1],
        crate::ast::Stmt::Let(ls) if matches!(ls.value, crate::ast::Expr::Map(_))
    ));
    match &body[2] {
        crate::ast::Stmt::Let(ls) if matches!(&ls.value, crate::ast::Expr::Index(_, _)) => {}
        _ => panic!("expected let with map index"),
    }
    assert!(matches!(
        &body[3],
        crate::ast::Stmt::Let(ls) if matches!(ls.value, crate::ast::Expr::MethodCall(_, ref n, _) if n == "length")
    ));
}

#[test]
fn lexes_compound_assignment_operators() {
    let kinds = lex_source("+= -= *= /= %=");
    assert!(kinds.contains(&TokenKind::PlusAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::MinusAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::StarAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::SlashAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::PercentAssign), "{:?}", kinds);
}

#[test]
fn compound_assignment_desugars_to_read_modify_write() {
    let program = parse_source("impl S { fn f(mut self) { x += 1 } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else {
        panic!("impl expected");
    };
    let crate::ast::Stmt::Assign(a) = &im.methods[0].body[0] else {
        panic!("assign expected");
    };
    assert!(
        matches!(
            &a.value,
            crate::ast::Expr::Binary(crate::ast::BinaryOp::Add, l, r)
                if matches!(**l, crate::ast::Expr::Ident(ref n) if *n == "x")
                    && matches!(**r, crate::ast::Expr::Int(1))
        ),
        "x += 1 should desugar to x = x + 1"
    );
}


#[test]
fn while_desugars_to_guarded_loop() {
    let program = parse_source("impl S { fn f(mut self) { while n < 3 { n += 1 } } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Loop(l) = &im.methods[0].body[0] else { panic!("loop") };
    assert!(l.item.is_none() && l.iterable.is_none(), "while lowers to a bare loop");
    // first body statement is the injected if !cond { break } guard
    let crate::ast::Stmt::If(g) = &l.body[0] else { panic!("guard") };
    assert!(matches!(&g.condition, crate::ast::Expr::Unary(crate::ast::UnaryOp::Not, _)));
    assert!(matches!(&g.then_body[0], crate::ast::Stmt::Break));
}

#[test]
fn range_iterable_parses() {
    let program = parse_source("impl S { fn f(mut self) { loop i in 0..n { } } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Loop(l) = &im.methods[0].body[0] else { panic!("loop") };
    assert_eq!(l.item.as_deref(), Some("i"));
    assert!(matches!(&l.iterable, Some(crate::ast::Expr::Range(_, _))));
}

#[test]
fn if_condition_is_not_a_struct_literal() {
    // regression: if flag { must parse as a condition, not lag { init
    let program = parse_source("impl S { fn f(mut self) { if flag { } } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    assert!(matches!(&im.methods[0].body[0], crate::ast::Stmt::If(_)));
}

#[test]
fn else_if_desugars_to_nested_if() {
    let program = parse_source("impl S { fn f(self, n: Int) -> Int { if n > 0 { return 1 } else if n == 0 { return 0 } else { return -1 } } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::If(outer) = &im.methods[0].body[0] else { panic!("if") };
    let eb = outer.else_body.as_ref().expect("else");
    assert_eq!(eb.len(), 1, "else body is a single nested if");
    assert!(matches!(eb[0], crate::ast::Stmt::If(_)), "else if desugars to else {{ if }}");
}

#[test]
fn reserved_keyword_is_not_an_identifier() {
    let toks = crate::lexer::Lexer::new("struct X { mut err: Int }\n")
        .tokenize()
        .expect("lex");
    let err = crate::parser::Parser::new(toks)
        .parse_program()
        .expect_err("err is a reserved keyword");
    assert!(
        err.message.contains("reserved keyword 'err'"),
        "diagnostic should name the keyword: {}",
        err.message
    );
}


#[test]
fn match_alternatives_and_wildcard_parse() {
    let program = parse_source("impl S { fn f(mut self) { match k { 1 | 2 => { } _ => { } } } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Match(m) = &im.methods[0].body[0] else { panic!("match") };
    assert_eq!(m.arms.len(), 2);
    assert_eq!(m.arms[0].or_patterns.len(), 1, "1 | 2 is two patterns");
    assert!(matches!(&m.arms[0].pattern, crate::ast::Expr::Int(1)));
    assert!(matches!(&m.arms[0].or_patterns[0], crate::ast::Expr::Int(2)));
    // _ is the wildcard binding-ident "_"
    assert!(matches!(&m.arms[1].pattern, crate::ast::Expr::Ident(n) if n == "_"));
    assert_eq!(m.arms[1].or_patterns.len(), 0);
}


#[test]
fn const_items_parse() {
    let program = parse_source("const MAX: Int = 10\nconst NAME = \"x\"\n");
    assert_eq!(program.items.len(), 2);
    let crate::ast::Item::Const(c) = &program.items[0] else { panic!("const") };
    assert_eq!(c.name, "MAX");
    assert!(c.ty.is_some());
    assert!(matches!(&c.value, crate::ast::Expr::Int(10)));
    let crate::ast::Item::Const(c2) = &program.items[1] else { panic!("const") };
    assert_eq!(c2.name, "NAME");
    assert!(c2.ty.is_none(), "inferred const has no annotation");
}

#[test]
fn option_constructors_parse() {
    let program =
        parse_source("impl S { fn f(mut self) -> Option[Int] { return some(5) } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Return(Some(e), ..) = &im.methods[0].body[0] else { panic!("return") };
    assert!(matches!(e, crate::ast::Expr::Some(b) if matches!(b.as_deref(), Some(crate::ast::Expr::Int(5)))));
    assert!(matches!(e, crate::ast::Expr::Some(Some(_))), "some(5) has a payload");

    let program = parse_source("impl S { fn f(mut self) -> Option[Int] { return none } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Return(Some(e), ..) = &im.methods[0].body[0] else { panic!("return") };
    assert!(matches!(e, crate::ast::Expr::None));
}

#[test]
fn option_match_patterns_parse() {
    let program = parse_source(
        "impl S { fn f(mut self, o: Option[Int]) { match o { some(v) => { } none => { } } } }\n",
    );
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Match(m) = &im.methods[0].body[0] else { panic!("match") };
    assert_eq!(m.arms.len(), 2);
    assert!(matches!(&m.arms[0].pattern,
        crate::ast::Expr::Some(b) if matches!(b.as_deref(), Some(crate::ast::Expr::Ident(n)) if n == "v")));
    assert!(matches!(&m.arms[1].pattern, crate::ast::Expr::None));
}

#[test]
fn nested_enum_match_patterns_parse() {
    // L7 nested: payload args of an enum pattern parse as patterns, so a
    // nested `Kind::Pair(Kind::Int(m))` and a `_` wildcard payload both parse.
    let program = parse_source(
        "impl S { fn f(mut self, k: Kind) -> Int { \
         match k { Kind::Pair(Kind::Int(m)) => { return m } \
                   Kind::Pair(_) => { return 0 } \
                   Kind::Int(n) => { return n } \
                   Kind::Nil => { return 0 } } } }\n",
    );
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Match(m) = &im.methods[0].body[0] else { panic!("match") };
    assert_eq!(m.arms.len(), 4);
    let crate::ast::Expr::Call(callee0, args0) = &m.arms[0].pattern else {
        panic!("nested payload must parse as a Call");
    };
    assert!(matches!(callee0.as_ref(), crate::ast::Expr::Ident(p) if p == "Kind::Pair"));
    assert!(matches!(&args0[0],
        crate::ast::Expr::Call(c, a) if matches!(c.as_ref(), crate::ast::Expr::Ident(p) if p == "Kind::Int")
            && matches!(a.as_slice(), [crate::ast::Expr::Ident(n)] if n == "m")));
    let crate::ast::Expr::Call(_, args1) = &m.arms[1].pattern else {
        panic!("wildcard payload must parse as a Call");
    };
    assert!(matches!(&args1[0], crate::ast::Expr::Ident(n) if n == "_"));
}

#[test]
fn lambda_literals_parse() {
    let program = parse_source(
        "impl S { fn f(mut self, xs: List[Int]) -> Int { \
         let dbl = |x| x * 2\n \
         let d2 = xs.map(|x| x * 2)\n \
         let inc = |n: Int| n + 1\n \
         let cl = |a: Int, b: Float| -> Bool a > b\n \
         let blk = |x: Int| -> Int { if x > 0 { return 1 } return 0 }\n \
         return dbl(3)\n } }\n",
    );
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let body = &im.methods[0].body;

    // |x| x * 2 — untyped, single expression body.
    let dbl = lambda_of(&body[0]);
    assert_eq!(dbl.params.len(), 1);
    assert!(dbl.params[0].ty == crate::ast::Type::Named("Any".to_string()));
    assert!(dbl.ret_ty.is_none());
    assert!(matches!(&dbl.body, crate::ast::LambdaBody::Expr(_)));

    // |n: Int| n + 1 — annotated param.
    let inc = lambda_of(&body[2]);
    assert!(inc.params[0].ty == crate::ast::Type::Named("Int".to_string()));

    // |a: Int, b: Float| -> Bool a > b — declared return + two params.
    let cl = lambda_of(&body[3]);
    assert_eq!(cl.params.len(), 2);
    assert!(cl.ret_ty.as_ref().is_some_and(|t| *t == crate::ast::Type::Named("Bool".to_string())));

    // block-bodied lambda.
    let blk = lambda_of(&body[4]);
    assert!(matches!(&blk.body, crate::ast::LambdaBody::Block(_)));
}

#[test]
fn parses_trait_and_trait_impl() {
    let program = parse_source(
        "trait Greeter { requires self.energy > 0\nfn greet(self, name: String) -> String }\n\
         struct Loud { mut energy: Int }\n\
         impl Greeter for Loud { requires self.energy > 0\nfn greet(self, name: String) -> String { return \"HELLO\" } }\n",
    );
    let crate::ast::Item::Trait(t) = &program.items[0] else { panic!("trait") };
    assert_eq!(t.name, "Greeter");
    assert_eq!(t.methods.len(), 1);
    assert!(t.methods[0].requires.is_some(), "trait method keeps its requires spec");
    assert!(t.methods[0].body.is_empty(), "trait methods have no body");

    let crate::ast::Item::Struct(_) = &program.items[1] else { panic!("struct") };
    let crate::ast::Item::Impl(im) = &program.items[2] else { panic!("impl") };
    assert_eq!(im.trait_name.as_deref(), Some("Greeter"));
    assert_eq!(im.target, "Loud");
}

#[test]
fn rejects_trait_method_with_body() {
    let src = "trait T { fn f(self) -> Int { return 0 } }\n";
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    let err = parser.parse_program().expect_err("trait method body must fail");
    assert!(err.message.contains("must not have a body"));
}

fn lambda_of(stmt: &crate::ast::Stmt) -> &crate::ast::LambdaDef {
    let crate::ast::Stmt::Let(l) = stmt else { panic!("let") };
    let crate::ast::Expr::Lambda(lam) = &l.value else { panic!("lambda") };
    lam.as_ref()
}

#[test]
fn parses_match_expression_in_value_position() {
    let program = parse_source(
        "impl S {\n\
             fn f(self) -> Int {\n\
                 let x = match 1 {\n\
                     0 => 10\n\
                     1 | 2 => 20\n\
                     k if k > 2 => 30\n\
                     _ => 40\n\
                 }\n\
                 return match x { _ => 0 }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let body = &im.methods[0].body;
    let crate::ast::Stmt::Let(l) = &body[0] else { panic!("let") };
    let crate::ast::Expr::Match(me) = &l.value else { panic!("match expr") };
    assert_eq!(me.arms.len(), 4);
    assert_eq!(me.arms[1].or_patterns.len(), 1);
    assert!(me.arms[2].guard.is_some());
    let crate::ast::Stmt::Return(Some(e), ..) = &body[1] else { panic!("return") };
    assert!(matches!(e, crate::ast::Expr::Match(_)), "match parses after return");
}

#[test]
fn match_in_statement_position_stays_a_statement() {
    let program = parse_source(
        "impl S { fn f(self) {\n\
             match 1 {\n\
                 _ => { }\n\
             }\n\
         } }\n",
    );
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    assert!(
        matches!(&im.methods[0].body[0], crate::ast::Stmt::Match(_)),
        "statement-position match keeps the statement form"
    );
}

#[test]
fn lambda_free_vars_finds_captures() {
    use crate::ast::{LambdaBody, LambdaDef, Param, Type};
    let lam = LambdaDef {
        id: crate::ast::NodeId(0),
        params: vec![
            Param { name: "x".into(), ty: Type::Named("Any".into()), is_mut: false, is_out: false },
        ],
        ret_ty: None,
        body: LambdaBody::Expr(Box::new(crate::ast::Expr::Binary(
            crate::ast::BinaryOp::Mul,
            Box::new(crate::ast::Expr::Ident("x".into())),
            Box::new(crate::ast::Expr::Ident("mul".into())),
        ))),
        line: 1,
        col: 1,
    };
    let fv = lam.free_vars();
    assert_eq!(fv, vec!["mul".to_string()]);
}

#[test]
fn struct_literal_spans_lines() {
    let program = parse_source(
        "struct Point { x: Int, y: Int }\n\
         impl S {\n\
             fn f(self) {\n\
                 let p = Point {\n\
                     x: 1,\n\
                     y: 2,\n\
                 }\n\
                 let q = Point { x: 3, y: 4 }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[1] else { panic!("impl") };
    let crate::ast::Stmt::Let(a) = &imp.methods[0].body[0] else { panic!("let") };
    let crate::ast::Expr::StructInit(_, fields) = &a.value else { panic!("struct init") };
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].0, "x");
    assert_eq!(fields[1].0, "y");
    let crate::ast::Stmt::Let(b) = &imp.methods[0].body[1] else { panic!("let") };
    assert!(matches!(b.value, crate::ast::Expr::StructInit(_, _)));
}

#[test]
fn list_literal_spans_lines() {
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 let xs = [\n\
                     1,\n\
                     2,\n\
                     3,\n\
                 ]\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Let(ls) = &imp.methods[0].body[0] else { panic!("let") };
    let crate::ast::Expr::List(items) = &ls.value else { panic!("list") };
    assert_eq!(items.len(), 3);
}

#[test]
fn map_literal_spans_lines() {
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 let m = {\n\
                     \"a\": 1,\n\
                     \"b\": 2,\n\
                 }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Let(ls) = &imp.methods[0].body[0] else { panic!("let") };
    let crate::ast::Expr::Map(kvs) = &ls.value else { panic!("map") };
    assert_eq!(kvs.len(), 2);
}

#[test]
fn multiline_literal_keeps_block_disambiguation() {
    // newlines inside literals must not make `if flag {` read as a struct init
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 let xs = [\n\
                     1,\n\
                 ]\n\
                 if xs.length() > 0 { }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    assert!(matches!(imp.methods[0].body[1], crate::ast::Stmt::If(_)));
}

#[test]
fn interp_format_spec_parses() {
    use crate::ast::{Align, SpecType};
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 let x = 3.5\n\
                 let s = \"{x:.2f}\"\n\
                 let t = \"{x:>10.2f}\"\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Let(ls) = &imp.methods[0].body[1] else { panic!("let") };
    let crate::ast::Expr::Interp(parts) = &ls.value else { panic!("interp") };
    let crate::ast::InterpPart::Expr(_, spec) = &parts[0] else { panic!("hole") };
    let spec = spec.as_ref().expect("format spec");
    assert_eq!(spec.precision, Some(2));
    assert_eq!(spec.ty, SpecType::F);
    assert_eq!(spec.align, None);

    let crate::ast::Stmt::Let(ts) = &imp.methods[0].body[2] else { panic!("let") };
    let crate::ast::Expr::Interp(tparts) = &ts.value else { panic!("interp") };
    let crate::ast::InterpPart::Expr(_, tspec) = &tparts[0] else { panic!("hole") };
    let tspec = tspec.as_ref().expect("format spec");
    assert_eq!(tspec.align, Some(Align::Right));
    assert_eq!(tspec.width, Some(10));
    assert_eq!(tspec.precision, Some(2));
    assert_eq!(tspec.ty, SpecType::F);
}

#[test]
fn interp_format_spec_zero_pad_and_type() {
    use crate::ast::{Align, SpecType};
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 let i = 42\n\
                 let s = \"{i:05d}\"\n\
                 let t = \"{i:>6}\"\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Let(ls) = &imp.methods[0].body[1] else { panic!("let") };
    let crate::ast::Expr::Interp(parts) = &ls.value else { panic!("interp") };
    let crate::ast::InterpPart::Expr(_, spec) = &parts[0] else { panic!("hole") };
    let spec = spec.as_ref().expect("format spec");
    assert_eq!(spec.fill, Some('0'));
    assert_eq!(spec.align, Some(Align::Right));
    assert_eq!(spec.width, Some(5));
    assert_eq!(spec.ty, SpecType::D);

    let crate::ast::Stmt::Let(ts) = &imp.methods[0].body[2] else { panic!("let") };
    let crate::ast::Expr::Interp(tparts) = &ts.value else { panic!("interp") };
    let crate::ast::InterpPart::Expr(_, tspec) = &tparts[0] else { panic!("hole") };
    let tspec = tspec.as_ref().expect("format spec");
    assert_eq!(tspec.fill, None);
    assert_eq!(tspec.align, Some(Align::Right));
    assert_eq!(tspec.width, Some(6));
    assert_eq!(tspec.ty, SpecType::G);
}

#[test]
fn power_operator_desugars_to_pow_method() {
    let program = parse_source("impl S { fn f(self) -> Float { return 2.0 ** 3.0 } }\n");
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Return(Some(r), ..) = &imp.methods[0].body[0] else { panic!("return") };
    let crate::ast::Expr::MethodCall(recv, name, args) = &*r else { panic!("method call") };
    assert_eq!(name, "pow");
    assert!(matches!(**recv, crate::ast::Expr::Float(2.0)));
    assert_eq!(args.len(), 1);
}

#[test]
fn power_is_right_associative() {
    let program = parse_source("impl S { fn f(self) -> Int { return 2 ** 3 ** 2 } }\n");
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Return(Some(r), ..) = &imp.methods[0].body[0] else { panic!("return") };
    let crate::ast::Expr::MethodCall(recv, name, args) = &*r else { panic!("method call") };
    assert_eq!(name, "pow");
    assert!(matches!(**recv, crate::ast::Expr::Int(2)));
    // the exponent is itself a pow: 2 ** (3 ** 2)
    let crate::ast::Expr::MethodCall(inner_recv, inner_name, inner_args) = &args[0] else {
        panic!("inner pow");
    };
    assert_eq!(inner_name, "pow");
    assert!(matches!(**inner_recv, crate::ast::Expr::Int(3)));
    assert_eq!(inner_args.len(), 1);
    assert!(matches!(inner_args[0], crate::ast::Expr::Int(2)));
}

#[test]
fn power_binds_tighter_than_mul_and_handles_unary() {
    let program = parse_source(
        "impl S { fn f(self) -> Float { return -2.0 ** 2.0 * 3.0 } }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Return(Some(r), ..) = &imp.methods[0].body[0] else { panic!("return") };
    // `-2.0 ** 2.0 * 3.0` = `(-(2.0 ** 2.0)) * 3.0`: outer is a Mul whose left
    // is a Neg whose operand is a pow call.
    let crate::ast::Expr::Binary(crate::ast::BinaryOp::Mul, l, r) = &*r else {
        panic!("mul");
    };
    assert!(matches!(**r, crate::ast::Expr::Float(3.0)));
    let crate::ast::Expr::Unary(crate::ast::UnaryOp::Neg, operand) = &**l else {
        panic!("neg");
    };
    let crate::ast::Expr::MethodCall(_, name, args) = &**operand else { panic!("pow") };
    assert_eq!(name, "pow");
    assert_eq!(args.len(), 1);
}

#[test]
fn lexer_emits_starstar_token() {
    let kinds = lex_source("a ** b");
    assert!(kinds.contains(&TokenKind::StarStar), "{:?}", kinds);
    // a single star still lexes as Star, and **= is not StarStar+Assign
    let kinds2 = lex_source("a * b *= c");
    assert!(kinds2.contains(&TokenKind::Star), "{:?}", kinds2);
    assert!(!kinds2.contains(&TokenKind::StarStar), "{:?}", kinds2);
    assert!(kinds2.contains(&TokenKind::StarAssign), "{:?}", kinds2);
}

#[test]
fn lexer_emits_bitwise_tokens() {
    let kinds = lex_source("a & b | c ^ d << 2 >> 2 ~x");
    assert!(kinds.contains(&TokenKind::Ampersand), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::Pipe), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::Caret), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::Shl), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::Shr), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::Tilde), "{:?}", kinds);
    // & and | still lex as their long forms when doubled
    let kinds2 = lex_source("a && b || c");
    assert!(kinds2.contains(&TokenKind::And) && !kinds2.contains(&TokenKind::Ampersand), "{:?}", kinds2);
    assert!(kinds2.contains(&TokenKind::Or) && !kinds2.contains(&TokenKind::Pipe), "{:?}", kinds2);
}

#[test]
fn lexer_emits_bitwise_compound_assignments() {
    let kinds = lex_source("&= |= ^= <<= >>=");
    assert!(kinds.contains(&TokenKind::BandAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::BorAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::XorAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::ShlAssign), "{:?}", kinds);
    assert!(kinds.contains(&TokenKind::ShrAssign), "{:?}", kinds);
    // a lone < or > still lexes as the comparison, and <= is not Shl
    let kinds2 = lex_source("a < b > c <= d >= e");
    assert!(kinds2.contains(&TokenKind::Lt) && kinds2.contains(&TokenKind::Gt), "{:?}", kinds2);
    assert!(!kinds2.contains(&TokenKind::Shl) && !kinds2.contains(&TokenKind::Shr), "{:?}", kinds2);
}

#[test]
fn bitwise_ops_follow_conventional_precedence() {
    let program = parse_source(
        "impl S { fn f(self) -> Int { return a & b | c ^ d << e } }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Return(Some(r), ..) = &imp.methods[0].body[0] else { panic!("return") };
    // `a & b | c ^ d << e` = `(a & b) | (c ^ (d << e))`: outer Bor, whose left
    // is a Band and whose right is a Bxor whose right is a Shl.
    let crate::ast::Expr::Binary(crate::ast::BinaryOp::Bor, l, r) = &*r else { panic!("bor") };
    assert!(matches!(**l, crate::ast::Expr::Binary(crate::ast::BinaryOp::Band, _, _)));
    let crate::ast::Expr::Binary(crate::ast::BinaryOp::Bxor, _, rr) = &**r else { panic!("bxor") };
    assert!(matches!(**rr, crate::ast::Expr::Binary(crate::ast::BinaryOp::Shl, _, _)));
}

#[test]
fn bitwise_assign_desugars_into_binary() {
    let program = parse_source("impl S { fn f(mut self) { x |= y } }\n");
    let crate::ast::Item::Impl(im) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Assign(a) = &im.methods[0].body[0] else { panic!("assign") };
    assert!(
        matches!(
            &a.value,
            crate::ast::Expr::Binary(crate::ast::BinaryOp::Bor, l, r)
                if matches!(**l, crate::ast::Expr::Ident(ref n) if *n == "x")
                    && matches!(**r, crate::ast::Expr::Ident(ref m) if *m == "y")
        ),
        "x |= y should desugar to x = x | y"
    );
}

#[test]
fn bitwise_not_unary_parses() {
    let program = parse_source("impl S { fn f(self) -> Int { return ~x } }\n");
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Return(Some(r), ..) = &imp.methods[0].body[0] else { panic!("return") };
    assert!(matches!(&*r, crate::ast::Expr::Unary(crate::ast::UnaryOp::Bnot, _)));
}

#[test]
fn pair_loop_parses() {
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 loop (k, v) in m { }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Loop(l) = &imp.methods[0].body[0] else { panic!("loop") };
    assert_eq!(l.item, None);
    assert_eq!(l.pair, Some(("k".to_string(), "v".to_string())));
    assert!(matches!(&l.iterable, Some(crate::ast::Expr::Ident(_))));
}

#[test]
fn pair_loop_requires_in() {
    let src = "impl S { fn f(self) { loop (k, v) m { } } }\n";
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    let err = parser.parse_program().expect_err("loop (k,v) needs 'in'");
    assert!(err.message.contains("'in'"), "{:?}", err.message);
}

#[test]
fn enumerate_loop_parses_as_pair() {
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 loop (i, x) in xs.enumerate() { }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Loop(l) = &imp.methods[0].body[0] else { panic!("loop") };
    assert_eq!(l.pair, Some(("i".to_string(), "x".to_string())));
    let crate::ast::Expr::MethodCall(base, name, args) = l.iterable.as_ref().expect("iterable")
    else {
        panic!("method call")
    };
    assert_eq!(name, "enumerate");
    assert!(args.is_empty());
    assert!(matches!(base.as_ref(), crate::ast::Expr::Ident(_)));
}

#[test]
fn zip_loop_parses_as_pair() {
    let program = parse_source(
        "impl S {\n\
             fn f(self) {\n\
                 loop (a, b) in xs.zip(ys) { }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[0] else { panic!("impl") };
    let crate::ast::Stmt::Loop(l) = &imp.methods[0].body[0] else { panic!("loop") };
    assert_eq!(l.pair, Some(("a".to_string(), "b".to_string())));
    let crate::ast::Expr::MethodCall(base, name, args) = l.iterable.as_ref().expect("iterable")
    else {
        panic!("method call")
    };
    assert_eq!(name, "zip");
    assert_eq!(args.len(), 1);
    assert!(matches!(base.as_ref(), crate::ast::Expr::Ident(_)));
}

#[test]
fn enum_declaration_parses() {
    let program = parse_source(
        "enum Shape {\n\
             Circle(Float),\n\
             Rect(Float, Float),\n\
             Empty,\n\
         }\n",
    );
    let crate::ast::Item::Enum(e) = &program.items[0] else { panic!("enum") };
    assert_eq!(e.name, "Shape");
    assert_eq!(e.variants.len(), 3);
    assert_eq!(e.variants[0].name, "Circle");
    assert_eq!(e.variants[0].fields.len(), 1);
    assert_eq!(e.variants[1].name, "Rect");
    assert_eq!(e.variants[1].fields.len(), 2);
    assert_eq!(e.variants[2].name, "Empty");
    assert!(e.variants[2].fields.is_empty());
}

#[test]
fn enum_construction_and_match_parse() {
    let program = parse_source(
        "enum Kind { Int(Int), Nil }\n\
         struct S { }\n\
         impl S {\n\
             fn f(self) -> Int {\n\
                 let k = Kind::Int(42)\n\
                 let mut n = 0\n\
                 match k {\n\
                     Kind::Int(v) => { n = v }\n\
                     Kind::Nil => { n = 0 }\n\
                 }\n\
                 return n\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Enum(e) = &program.items[0] else { panic!("enum") };
    assert_eq!(e.name, "Kind");
    let crate::ast::Item::Impl(imp) = &program.items[2] else { panic!("impl") };
    let crate::ast::Stmt::Let(l) = &imp.methods[0].body[0] else { panic!("let") };
    let crate::ast::Expr::Call(callee, args) = &l.value else { panic!("call") };
    let crate::ast::Expr::Ident(path) = callee.as_ref() else { panic!("path") };
    assert_eq!(path, "Kind::Int");
    assert_eq!(args.len(), 1);
    let crate::ast::Stmt::Match(ms) = &imp.methods[0].body[2] else { panic!("match") };
    assert_eq!(ms.arms.len(), 2);
}

#[test]
fn match_guard_and_range_parse() {
    let program = parse_source(
        "struct S { }\n\
         impl S {\n\
             fn f(self, n: Int) -> Int {\n\
                 match n {\n\
                     x if x < 0 => { return 1 }\n\
                     0..5 => { return 2 }\n\
                     _ => { return 3 }\n\
                 }\n\
             }\n\
         }\n",
    );
    let crate::ast::Item::Impl(imp) = &program.items[1] else { panic!("impl") };
    let crate::ast::Stmt::Match(ms) = &imp.methods[0].body[0] else { panic!("match") };
    assert_eq!(ms.arms.len(), 3);
    assert!(ms.arms[0].guard.is_some(), "guarded arm keeps its guard");
    assert!(ms.arms[1].guard.is_none());
    assert!(matches!(
        &ms.arms[1].pattern,
        crate::ast::Expr::Range(_, _)
    ));
    assert!(matches!(
        &ms.arms[2].pattern,
        crate::ast::Expr::Ident(_)
    ));
}

#[test]
fn parses_export_fn_item() {
    let program = parse_source(
        "export fn aegis_add(a: Int, b: Int) -> Int {\n\
             return a + b\n\
         }\n\
         export fn aegis_touch() {\n\
             let x = 1\n\
         }\n",
    );
    assert_eq!(program.items.len(), 2);
    let crate::ast::Item::ExportFn(first) = &program.items[0] else {
        panic!("export fn");
    };
    assert_eq!(first.name, "aegis_add");
    assert_eq!(first.params.len(), 2);
    assert_eq!(first.params[0].name, "a");
    assert!(matches!(&first.params[1].ty, crate::ast::Type::Named(n) if n == "Int"));
    assert!(matches!(&first.ret_ty, Some(crate::ast::Type::Named(n)) if n == "Int"));
    assert_eq!(first.body.len(), 1);
    let crate::ast::Item::ExportFn(second) = &program.items[1] else {
        panic!("export fn");
    };
    assert_eq!(second.name, "aegis_touch");
    assert!(second.params.is_empty());
    assert!(second.ret_ty.is_none(), "a bodiless arrow means a void export");
}

#[test]
fn export_fn_accepts_sized_widths_and_no_return() {
    let program = parse_source("export fn aegis_width(x: u32, y: f32) { }\n");
    let crate::ast::Item::ExportFn(e) = &program.items[0] else {
        panic!("export fn");
    };
    assert!(matches!(&e.params[0].ty, crate::ast::Type::Named(n) if n == "u32"));
    assert!(matches!(&e.params[1].ty, crate::ast::Type::Named(n) if n == "f32"));
    assert!(e.ret_ty.is_none());
}

#[test]
fn parses_handle_type_with_a_phantom_tag() {
    let program = parse_source("extern \"C\" fn open(p: Handle[FILE]) -> Handle[FILE]\n");
    let crate::ast::Item::ExternFn(f) = &program.items[0] else {
        panic!("extern fn");
    };
    assert!(matches!(&f.params[0].ty, crate::ast::Type::Handle(t) if t == "FILE"));
    assert!(matches!(&f.ret_ty, Some(crate::ast::Type::Handle(t)) if t == "FILE"));
}

#[test]
fn parses_out_param_in_extern_declaration() {
    let program = parse_source("extern \"C\" fn open(path: Str, out db: Handle[Db]) -> Int\n");
    let crate::ast::Item::ExternFn(f) = &program.items[0] else {
        panic!("extern fn");
    };
    assert_eq!(f.params[0].is_out, false);
    assert_eq!(f.params[1].is_out, true);
    assert!(matches!(&f.params[1].ty, crate::ast::Type::Handle(t) if t == "Db"));
}

#[test]
fn parses_out_argument_in_call() {
    let program = parse_source(
        "extern \"C\" fn open(path: Str, out db: Handle[Db]) -> Int\n\
         struct S { }\nimpl S {\n  fn f(self) -> Int {\n    let rc = open(\"x\", out db)\n    return rc\n  }\n}\n",
    );
    let body = format!("{:?}", program.items);
    assert!(body.contains("Out(\"db\")"), "out argument parsed: {}", body);
}

#[test]
fn out_keyword_stays_an_identifier_in_other_positions() {
    let program = parse_source(
        "struct S { }\nimpl S {\n  fn f(self, out: Int) -> Int {\n    let out = out + 1\n    return out\n  }\n}\n",
    );
    let crate::ast::Item::Impl(im) = &program.items[1] else {
        panic!("impl");
    };
    assert_eq!(im.methods[0].params[1].name, "out");
    assert_eq!(im.methods[0].params[1].is_out, false);
    let body = format!("{:?}", program.items);
    assert!(body.contains("Ident(\"out\")"), "`out` stays an identifier: {}", body);
}

#[test]
fn parses_null_literal() {
    let program = parse_source("struct S { }\nimpl S {\n  fn f(self, h: Handle[Db]) -> Bool {\n    return h == null\n  }\n}\n");
    let body = format!("{:?}", program.items);
    assert!(body.contains("Null"), "null parsed as a literal: {}", body);
}

#[test]
fn rejects_handle_without_a_name_tag() {
    let mut lexer = Lexer::new(
        "struct S { }\nimpl S {\n  fn f(self, h: Handle[Int]) -> Bool {\n    return h == null\n  }\n}\n",
    );
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    let err = parser.parse_program().expect_err("Handle[Int] must be rejected");
    assert!(
        err.message.contains("Handle requires a name tag"),
        "unexpected error: {}",
        err.message
    );
}

