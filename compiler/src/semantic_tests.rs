use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::semantic::Analyzer;

fn analyze(src: &str) -> Vec<(String, String)> {
    analyze_full(src)
        .into_iter()
        .map(|(c, m, _, _)| (c, m))
        .collect()
}

fn analyze_full(src: &str) -> Vec<(String, String, usize, usize)> {
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("parsing failed");
    let mut analyzer = Analyzer::new();
    analyzer.check_program(&program);
    analyzer
        .diagnostics
        .iter()
        .map(|d| (d.category.to_string(), d.message.clone(), d.line, d.col))
        .collect()
}

#[test]
fn accepts_valid_bank_example() {
    let src = r#"
@module bank
state OrderState { Pending, Paid, Shipped }
struct BankAccount { owner: String, mut balance: Int }
impl BankAccount {
    requires amount > 0
    ensures self.balance == old(self.balance) + amount
    fn deposit(mut self, amount: Int) -> Result[Empty, Error] {
        self.balance = self.balance + amount
        return ok
    }
}
struct OrderStack { }
impl OrderStack @ OrderState {
    fn process_payment(mut self) {
        self.transition(OrderState::Paid)
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn rejects_unknown_struct_in_impl() {
    let src = "impl Ghost { fn f(mut self) {} }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "module" && m.contains("Ghost")));
}

#[test]
fn rejects_undefined_variable() {
    let src = "struct S { }\nimpl S { fn f(mut self) { let x = missing_value } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "name"));
}

#[test]
fn rejects_assign_to_immutable() {
    let src = "struct S { }\nimpl S { fn f(mut self) { let x = 1\nx = 2 } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "mutability" && m.contains("x")));
}

#[test]
fn allows_assign_to_mutable() {
    let src = "struct S { }\nimpl S { fn f(mut self) { let mut x = 1\nx = 2 } }\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn rejects_type_mismatch_in_let() {
    let src = "struct S { }\nimpl S { fn f(mut self) { let x: Int = \"hello\" } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "type"));
}

#[test]
fn rejects_arithmetic_on_strings() {
    // L1 gives strings `+` (concat) only; the other numeric ops stay illegal.
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { let x = \"a\" - \"b\" } }\n");
    assert!(diags.iter().any(|(c, _)| c == "type"));
    // ...and `+` on two Strings is accepted (types as String, no diagnostic).
    let ok = analyze("struct S { }\nimpl S { fn f(mut self) { let x = \"a\" + \"b\" } }\n");
    assert!(ok.is_empty(), "string concat should type-check: {:?}", ok);
}

#[test]
fn rejects_if_non_bool_condition() {
    let src = "struct S { }\nimpl S { fn f(mut self) { if 1 { } } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("Bool")));
}

#[test]
fn rejects_unknown_method() {
    let src = "struct S { }\nimpl S { fn f(mut self) { self.does_not_exist() } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "name"));
}

#[test]
fn allows_valid_method_call() {
    let src = "struct S { }\nimpl S {\n  fn g(mut self) { }\n  fn f(mut self) { self.g() }\n}\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn rejects_invalid_field_access() {
    let src = "struct S { x: Int }\nimpl S { fn f(mut self) { self.missing } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "name" && m.contains("missing")));
}

#[test]
fn rejects_transition_outside_gated_impl() {
    let src = "struct S { }\nimpl S { fn f(mut self) { self.transition(StateX::A) } }\n";
    let diags = analyze(src);
    // StateX is unknown -> state error
    assert!(diags.iter().any(|(c, _)| c == "state"));
}

#[test]
fn rejects_bad_state_variant() {
    let src = "state S { A }\nstruct T { }\nimpl T @ S { fn f(mut self) { self.transition(S::B) } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "state" && m.contains("B")));
}

#[test]
fn rejects_unknown_module_import() {
    let src = "import @ghost_land\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "module"));
}

#[test]
fn rejects_private_struct_from_other_module() {
    let src = r#"
@module users
struct Secret { n: Int }
@module app
import @users
struct App { }
impl App {
  fn run(self) -> Int {
    let s = Secret { n: 1 }
    return s.n
  }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "visibility"
            && m.contains("struct 'Secret' is private to module 'users'")),
        "unexpected: {:?}",
        diags
    );
}

#[test]
fn rejects_private_field_from_other_module() {
    let src = r#"
@module users
pub struct Person { pub name: String, age: Int }
@module app
import @users
struct App { }
impl App {
  fn run(self) -> Int {
    let p = Person { name: "ana" }
    return p.age
  }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "visibility"
            && m.contains("field 'age' of struct 'Person' is private to module 'users'")),
        "unexpected: {:?}",
        diags
    );
}

#[test]
fn rejects_private_field_in_other_module_init() {
    let src = r#"
@module users
pub struct Person { pub name: String, age: Int }
@module app
import @users
struct App { }
impl App {
  fn run(self) -> Int {
    let p = Person { name: "ana", age: 30 }
    return p.name.length
  }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "visibility"
            && m.contains("field 'age' of struct 'Person' is private to module 'users'")),
        "unexpected: {:?}",
        diags
    );
}

#[test]
fn allows_pub_struct_fields_and_methods_across_modules() {
    let src = r#"
@module users
pub struct Person { pub name: String, pub age: Int }
impl Person {
  fn greet(self) -> String { return "hi " + self.name }
}
@module app
import @users
struct App { }
impl App {
  fn run(self) -> Int {
    let p = Person { name: "ana", age: 30 }
    if p.name != "ana" { return 1 }
    if p.greet() != "hi ana" { return 2 }
    return p.age
  }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn allows_private_usage_within_own_module() {
    let src = r#"
@module users
struct Person { name: String, age: Int }
impl Person {
  fn describe(self) -> String { return self.name + "-" + str(self.age) }
}
struct App { }
impl App {
  fn run(self) -> Int {
    let p = Person { name: "ana", age: 30 }
    if p.name != "ana" { return 1 }
    return p.describe().length()
  }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn rejects_return_value_no_return_type() {
    let src = "struct S { }\nimpl S { fn f(mut self) { return 5 } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "type"));
}

#[test]
fn rejects_unhandled_result() {
    let src = "struct S { }\nimpl S {\n  fn make(mut self) -> Result[Empty, Error] { return ok }\n  fn f(mut self) { self.make() }\n}\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "result"));
}

#[test]
fn accepts_result_returned() {
    let src = "struct S { }\nimpl S {\n  fn make(mut self) -> Result[Empty, Error] { return ok }\n  fn f(mut self) -> Result[Empty, Error] { return self.make() }\n}\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn accepts_match_on_result() {
    let src = "struct S { }\nimpl S {\n  fn make(mut self) -> Result[Int, Error] { return err }\n  fn f(mut self) {\n    match self.make() {\n      res => { }\n    }\n  }\n}\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn rejects_transition_between_states() {
    let src = "state A { X }\nstate B { Y }\nstruct T { }\nimpl T @ A::X { fn f(mut self) { self.transition(B::Y) } }\n";
    let diags = analyze(src);
    assert!(diags
        .iter()
        .any(|(c, m)| c == "state" && m.contains("leaves gated state 'A'")));
}

#[test]
fn rejects_transition_target_missing_colonpath() {
    let src = "state A { X }\nstruct T { }\nimpl T @ A { fn f(mut self) { self.transition(SomeState) } }\n";
    let diags = analyze(src);
    assert!(diags
        .iter()
        .any(|(c, m)| c == "state" && m.contains("State::Variant")));
}

#[test]
fn rejects_transition_to_unknown_state() {
    let src = "state A { X }\nstruct T { }\nimpl T @ A { fn f(mut self) { self.transition(GhostState::X) } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "state" && m.contains("unknown state")));
}

#[test]
fn diagnostics_carry_positions() {
    let src = "struct S { }\nimpl S {\n  fn f(mut self) {\n    let x = missing_value\n  }\n}\n";
    let diags = analyze_full(src);
    let (c, _, line, col) = diags.iter().find(|(c, _, _, _)| c == "name").expect("expected an undefined-variable diagnostic");
    assert_eq!(*c, "name");
    assert!(*line > 0, "undefined-variable diagnostic should carry a line, got 0");
    assert!(*col > 0, "undefined-variable diagnostic should carry a col, got 0");
}

#[test]
fn transition_diagnostic_carries_position() {
    let src = "state A { X }\nstruct T { }\nimpl T @ A { fn f(mut self) {\n  self.transition(GhostState::X)\n} }\n";
    let diags = analyze_full(src);
    let (_, _, line, col) = diags
        .iter()
        .find(|(c, _, _, _)| c == "state")
        .expect("expected a state diagnostic");
    assert!(*line > 0, "transition diagnostic should carry a line, got 0");
    assert!(*col > 0, "transition diagnostic should carry a col, got 0");
}

#[test]
fn rejects_assign_to_immutable_field() {
    let src = "struct S { x: Int }\nimpl S { fn f(mut self) { self.x = 5 } }\n";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "mutability" && m.contains("field 'x'")));
}

#[test]
fn accepts_assign_to_mutable_field() {
    let src = "struct S { mut x: Int }\nimpl S { fn f(mut self) { self.x = 5 } }\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn rejects_field_mutation_through_immutable_self() {
    let src = "struct S { mut x: Int }\nimpl S { fn f(self) { self.x = 5 } }\n";
    let diags = analyze(src);
    assert!(diags
        .iter()
        .any(|(c, m)| c == "mutability" && m.contains("immutable 'self'")));
}

#[test]
fn accepts_event_payload_matching_handler() {
    let src = "struct M { n: Int }\nimpl M {\n  fn run(mut self) {\n    emit Scored(7, self)\n    on Scored(amount: Int, src: M) { let x = amount }\n  }\n}\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn rejects_event_payload_arity_mismatch() {
    let src = "struct M { n: Int }\nimpl M {\n  fn run(mut self) {\n    emit Scored(7)\n    on Scored(amount: Int, src: M) { }\n  }\n}\n";
    let diags = analyze(src);
    assert!(diags
        .iter()
        .any(|(c, m)| c == "event" && m.contains("arity")));
}

#[test]
fn rejects_conflicting_on_handler_payloads() {
    let src = "struct M { n: Int }\nimpl M {\n  fn a(mut self) { on Scored(amount: Int) { } }\n  fn b(mut self) { on Scored(flag: Bool) { } }\n}\n";
    let diags = analyze(src);
    assert!(diags
        .iter()
        .any(|(c, m)| c == "event" && m.contains("conflicting")));
}

#[test]
fn accepts_map_literal_and_operations() {
    let src = "struct M { scores: Map[String, Int] }\nimpl M {\n  fn run(mut self) -> Int {\n    let mut m = {\"a\": 1, \"b\": 2}\n    let n = m.length()\n    let hit = m.contains(\"a\")\n    let v = m[\"a\"]\n    m.insert(\"c\", 3)\n    return m[\"c\"]\n  }\n}\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected: {:?}", diags);
}

#[test]
fn rejects_unsupported_map_key_type() {
    let src = "struct M { }\nimpl M {\n  fn run(mut self) {\n    let mut m = {1.5: 1}\n  }\n}\n";
    let diags = analyze(src);
    assert!(diags
        .iter()
        .any(|(c, m)| c == "type" && m.contains("map key")));
}

#[test]
fn rejects_insert_into_immutable_map() {
    let src = "struct M { }\nimpl M {\n  fn run(mut self) {\n    let m = {\"a\": 1}\n    m.insert(\"b\", 2)\n  }\n}\n";
    let diags = analyze(src);
    assert!(diags
        .iter()
        .any(|(c, m)| c == "mut" && m.contains("insert requires mutable map")));
}

// ---------------------------------------------------------------------------
// L1: IO builtins
// ---------------------------------------------------------------------------

#[test]
fn io_builtins_type_check() {
    let src = "struct S { }\nimpl S { fn f(mut self) {\n  println(1)\n  print(\"hi\")\n  let s = str(42) + \"!\"\n  if argc() > 0 { print(arg(0)) }\n} }";
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "io builtins should type-check: {:?}", diags);
}

#[test]
fn io_builtins_reject_bad_args() {
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { println([1, 2]) } }\n");
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("cannot print")),
        "{:?}",
        diags
    );
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { println(1, 2) } }\n");
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("exactly one")), "{:?}", diags);
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { arg(\"x\") } }\n");
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("Int")), "{:?}", diags);
}

#[test]
fn hash_builtin_type_checks_and_rejects_bad_args() {
    let src = "struct S { }\nimpl S { fn f(mut self) { let a = hash(1)\n  let b = hash(true)\n  let c = hash(\"x\")\n  if a > b { print(c) } } }";
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "hash should accept Int/Bool/Str: {:?}", diags);
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { hash(1, 2) } }\n");
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("exactly one")), "{:?}", diags);
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { hash([1, 2]) } }\n");
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("hash argument must be an Int, Bool, or String")),
        "{:?}",
        diags
    );
}


#[test]
fn list_dir_builtin_type_checks_and_rejects_bad_args() {
    let src = "struct S { }\nimpl S { fn f(mut self) {\n  let a = list_dir(\"x\")\n  match a {\n    ok(es) => { let n = es.length() }\n    err(e) => {    }\n  }\n} }";
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "list_dir should accept a String path: {:?}", diags);
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { list_dir() } }\n");
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("exactly one")), "{:?}", diags);
    let diags = analyze("struct S { }\nimpl S { fn f(mut self) { list_dir(42) } }\n");
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("list_dir path must be a String")),
        "{:?}",
        diags
    );
}


#[test]
fn allows_string_le_ge_and_float_mod() {
    let src = "struct S { }\nimpl S { fn f(mut self) {\n  let a = \"x\" <= \"y\"\n  let b = \"x\" >= \"y\"\n  let c = 1.5 % 2.0\n} }";
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "string le/ge + float mod should type-check: {:?}", diags);
}


#[test]
fn range_binds_item_to_int() {
    // a range loop is well-formed; the item is an Int (no diagnostics).
    let ok = analyze_full("struct S { }\nimpl S { fn f(mut self) { loop i in 0..3 { let j = i + 1 } } }");
    assert!(ok.is_empty(), "{:?}", ok);
}

#[test]
fn string_index_types_as_string() {
    let ok = analyze_full("struct S { }\nimpl S { fn f(mut self) { let c = \"abc\"[0] } }");
    assert!(ok.is_empty(), "{:?}", ok);
}


#[test]
fn consts_resolve_in_bodies_but_reject_bad_decls() {
    // A const is usable everywhere an Int is expected.
    let ok = analyze_full("const K = 5\nstruct S { }\nimpl S { fn f(mut self) { let x = K + 1 } }");
    assert!(ok.is_empty(), "{:?}", ok);
    // Non-literal initializer.
    let diags = analyze("const K = 1 + 2\n");
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("literal")), "{:?}", diags);
    // Type annotation mismatch.
    let diags = analyze("const K: Int = \"s\"\n");
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("declared as")), "{:?}", diags);
    // Duplicate.
    let diags = analyze("const K = 1\nconst K = 2\n");
    assert!(diags.iter().any(|(c, m)| c == "name" && m.contains("defined twice")), "{:?}", diags);
    // Assignment rejected.
    let diags = analyze("const K = 1\nstruct S { }\nimpl S { fn f(mut self) { K = 2 } }");
    assert!(diags.iter().any(|(c, m)| c == "mutability" && m.contains("const 'K'")), "{:?}", diags);
}

#[test]
fn option_constructors_and_patterns_type_check() {
    let src = r#"
struct S { }
impl S {
    fn box_it(self, x: Int) -> Option[Int] {
        if x > 0 {
            return some(x)
        }
        return none
    }
    fn unbox(self, o: Option[Int]) -> Int {
        match o {
            some(v) => { return v }
            none => { return 0 }
        }
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "some/none constructors + match patterns: {:?}", diags);
}

#[test]
fn none_is_polymorphic_over_option() {
    // `none` has no payload so it must unify with any Option[T].
    let src = r#"
struct S { }
impl S {
    fn a(self) -> Option[String] { return none }
    fn b(self) -> Option[Int] { return none }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "none should unify with any Option payload: {:?}", diags);
}

#[test]
fn ok_err_match_patterns_accept_option_scrutinee() {
    // The generalized destructuring lets ok(v)/err(e) also inspect an Option.
    let src = r#"
struct S { }
impl S {
    fn f(self, o: Option[Int]) -> Int {
        match o {
            ok(v) => { return v }
            err(e) => { return 0 }
        }
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "ok/err patterns over Option scrutinee: {:?}", diags);
}

#[test]
fn option_payload_binds_to_declared_container_type() {
    let src = r#"
struct S { }
impl S {
    fn f(self, o: Option[List[Int]]) -> List[Int] {
        match o {
            some(xs) => { return xs }
            none => { return [0] }
        }
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "some(xs) binds a List payload: {:?}", diags);
}

#[test]
fn rejects_some_in_int_context() {
    let src = "struct S { }\nimpl S { fn f(mut self) -> Int { return some(1) } }";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "type"), "{:?}", diags);
}

#[test]
fn rejects_none_as_non_option_value() {
    let src = "struct S { }\nimpl S { fn f(mut self) { let x: Int = none } }";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, _)| c == "type"), "{:?}", diags);
}

#[test]
fn rejects_option_pattern_on_non_option_scrutinee() {
    let src = "struct S { }\nimpl S { fn f(mut self, n: Int) { match n { some(v) => { } none => { } } } }";
    let diags = analyze(src);
    assert!(diags.iter().any(|(c, m)| c == "type" && m.contains("Option")), "{:?}", diags);
}

#[test]
fn accepts_closure_hof_methods() {
    let src = r#"
struct S { }
impl S {
    fn f(self, xs: List[Int]) -> Int {
        let doubled = xs.map(|x| x * 2)
        let evens = xs.filter(|x| x % 2 == 0)
        let total = xs.fold(0, |acc, x| acc + x)
        let sorted = xs.sort(|a, b| a - b)
        return doubled.length() + evens.length() + total + sorted[0]
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "HOF methods accepted: {:?}", diags);
}

#[test]
fn accepts_closure_capture_and_call() {
    let src = r#"
struct S { }
impl S {
    fn f(self, xs: List[Int]) -> Int {
        let mul = 3
        let tri = xs.map(|x| x * mul)
        let inc = |n: Int| n + 1
        return tri[0] + inc(4)
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "scalar capture + stored closure call: {:?}", diags);
}

#[test]
fn accepts_block_bodied_closure() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let classify = |x: Int| -> Int {
            if x % 2 == 0 {
                return 1
            }
            return 0
        }
        return classify(4)
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "block-bodied closure: {:?}", diags);
}

#[test]
fn accepts_builtin_call_in_closure() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let g = |x: Int| -> Int {
            println("v " + str(x))
            return x
        }
        return g(3)
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "builtin call inside closure: {:?}", diags);
}

#[test]
fn accepts_extern_call_in_closure() {
    let src = r#"
extern "C" fn h_get(v: Int) -> Int
struct S { }
impl S {
    fn f(self) -> Int {
        let g = |x: Int| h_get(x) + 1
        return g(1)
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "extern call inside closure: {:?}", diags);
}

#[test]
fn accepts_capturing_closure_value_in_closure() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let step = |x: Int| x + 1
        let twice = |x: Int| step(step(x))
        return twice(1)
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "closure-value capture: {:?}", diags);
}

#[test]
fn accepts_capturing_handle_in_closure() {
    let src = r#"
extern "C" fn h_new(v: Int) -> Handle[Counter]
extern "C" fn h_get(c: Handle[Counter]) -> Int
struct S { }
impl S {
    fn f(self) -> Int {
        let c: Handle[Counter] = h_new(1)
        let g = |x: Int| h_get(c) + x
        return g(1)
    }
}
"#;
    let diags = analyze_full(src);
    assert!(diags.is_empty(), "handle capture + extern call: {:?}", diags);
}

#[test]
fn rejects_capturing_container_in_closure() {
    let src = r#"
struct S { }
impl S {
    fn f(self, xs: List[Int]) -> Int {
        let g = |x: Int| xs.length() + x
        return g(1)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "List capture is now allowed (L8): {:?}",
        diags
    );
}

#[test]
fn accepts_capturing_named_struct_in_closure() {
    let src = r#"
struct T { v: Int }
impl T {
    fn g(self) -> Int { return self.v }
}
struct S { }
impl S {
    fn f(self, t: T) -> Int {
        let g = |x: Int| t.g() + x
        return g(1)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "Named struct capture should now succeed: {:?}",
        diags
    );
}

#[test]
fn rejects_capturing_self_in_closure() {
    let src = r#"
struct S { field: Int }
impl S {
    fn f(mut self) -> Int {
        let g = |x: Int| self.field + x
        return g(1)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "lambda" && m.contains("self")),
        "self capture rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_nested_closures() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let outer = |a: Int| |b: Int| a + b
        let add5 = outer(5)
        let r = add5(3)
        return r
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "nested closures accepted: {:?}",
        diags
    );
}

#[test]
fn accepts_nested_block_closure_returning_closure() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let mk = |offset: Int| {
            let inner = |x: Int| offset + x
            return inner
        }
        let g = mk(10)
        return g(2)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "block-bodied nested closure with inferred return type: {:?}",
        diags
    );
}

#[test]
fn accepts_next_loop_over_user_type() {
    let src = r#"
struct Counter { mut n: Int }
impl Counter {
    fn next(mut self) -> Option[Int] {
        self.n = self.n + 1
        if self.n > 3 {
            return none
        }
        return some(self.n)
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let mut c = Counter { n: 0 }
        let mut sum = 0
        loop x in c {
            sum = sum + x
        }
        return sum
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "user-type iterator loop accepted: {:?}",
        diags
    );
}

#[test]
fn accepts_next_loop_over_trait_impl() {
    let src = r#"
trait Iterable[T] {
    fn next(mut self) -> Option[T]
}
struct Range2 { mut lo: Int, hi: Int }
impl Iterable[Int] for Range2 {
    fn next(mut self) -> Option[Int] {
        self.lo = self.lo + 1
        if self.lo >= self.hi {
            return none
        }
        return some(self.lo)
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let mut r = Range2 { lo: 0, hi: 4 }
        let mut sum = 0
        loop x in r {
            sum = sum + x
        }
        return sum
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "trait-based iterator loop accepted: {:?}",
        diags
    );
}

#[test]
fn rejects_next_loop_over_type_without_next() {
    let src = r#"
struct NotIter { }
impl NotIter {
    fn peek(self) -> Int { return 0 }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let n = NotIter { }
        loop x in n {
        }
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("has no next()")),
        "looping over a type without next() must fail: {:?}",
        diags
    );
}

#[test]
fn rejects_next_loop_over_non_option_next() {
    let src = r#"
struct BadNext { mut n: Int }
impl BadNext {
    fn next(mut self) -> Int {
        self.n = self.n + 1
        return self.n
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let b = BadNext { n: 0 }
        loop x in b {
        }
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("requires next() to return Option[T]")),
        "looping over a next() that returns non-Option must fail: {:?}",
        diags
    );
}

#[test]
fn rejects_filter_predicate_returning_non_bool() {
    let src = r#"
struct S { }
impl S {
    fn f(self, xs: List[Int]) -> Int {
        let evens = xs.filter(|x| x * 2)
        return evens.length()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("Bool")),
        "filter predicate must be Bool: {:?}",
        diags
    );
}

#[test]
fn rejects_closure_arity_mismatch() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let inc = |n: Int| n + 1
        return inc(1, 2)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("arity")),
        "closure arity mismatch: {:?}",
        diags
    );
}

#[test]
fn accepts_sealed_builtin_impls() {
    let src = r#"
impl Int {
    fn clamp(self, lo: Int, hi: Int) -> Int {
        if self < lo { return lo }
        if self > hi { return hi }
        return self
    }
}
impl Float {
    fn twice(self) -> Float {
        return self * 2.0
    }
}
impl String {
    fn is_hi(self) -> Bool {
        return self == "hi"
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let a = 5.clamp(1, 3)
        let b = (-2).clamp(-4, 0)
        let c = 4.5.twice()
        let d = "hi".is_hi()
        if d { return a } else { return b }
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "sealed builtin impls should pass: {:?}", diags);
}

#[test]
fn rejects_wrong_arg_type_on_sealed_builtin_method() {
    let src = r#"
impl Int {
    fn min(self, o: Int) -> Int {
        if self < o { return self }
        return o
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        return 5.min("boom")
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("arg 0 of min") && m.contains("Int") && m.contains("Str")),
        "arg-type mismatch on builtin method: {:?}",
        diags
    );
}

#[test]
fn rejects_impl_on_non_struct_non_builtin_target() {
    let src = "impl Bool { fn f(self) -> Bool { return true } }\n";
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "module" && m.contains("sealed builtin")),
        "impl on Bool must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_str_alias_for_string() {
    let src = "struct S { mut s: Str }\nimpl S { fn f(self) -> Int { return self.s.length() } }\n";
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "`Str` must alias `String`: {:?}", diags);
}

#[test]
fn ok_return_in_empty_method_is_explained() {
    let src = "struct S { }\nimpl S { fn f(self) -> Empty { return ok } }\n";
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("`ok`/`err` produces a Result")),
        "bare `return ok` in an Empty method should be explained: {:?}",
        diags
    );
}

#[test]
fn accepts_stdlib_string_builtins() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let s = "  a,b,c  "
        let t = s.trim()
        let parts = t.split(",")
        let joined = parts.join("|")
        return joined.length()
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "split/join/trim should type-check: {:?}", diags);
}

#[test]
fn accepts_numeric_math_builtins() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Float {
        let a = (3).to_float()
        let b = (3.9).to_int()
        let c = (2.5).round() + (2.1).ceil() + (2.9).trunc()
        let d = (2.0).pow(3.0)
        let e = (0.5).sin() + (0.5).cos() + (0.5).tan()
        let g = (1.0).log() + (100.0).log10() + (0.0).exp()
        return a + b.to_float() + c + d + e + g
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "numeric math builtins should type-check: {:?}", diags);
}

#[test]
fn rejects_pow_with_int_exponent() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Float {
        return (2.0).pow(3)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("pow exponent") && m.contains("Float")),
        "pow with an Int exponent must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_sized_widths_and_conversions() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let a: i8 = 127
        let b: i16 = -300
        let c: u32 = 4000000000
        let d: f32 = 1.5
        let sum = c + 1
        let narrow = b.to_i8()
        let widen = a.to_i64()
        let f64 = d.to_f64()
        let u = c.to_u64()
        let as_int = u.to_int()
        let as_float = as_int.to_float()
        let e = as_float == 4000000000.0
        let neg: i32 = -7
        let as_f32 = neg.to_f32()
        let good = narrow == -44 && widen == 127 && u == c.to_u64() && e && as_f32 == -7.0
        if good {
            return 0
        }
        return 1
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "sized widths + conversions should type-check: {:?}", diags);
}

#[test]
fn rejects_width_mismatch_arithmetic() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let a: i32 = 5
        let b: i16 = 3
        return a + b
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("matching numeric operands")),
        "i32 + i16 must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_bitwise_ops_on_ints() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let a: u32 = 4294967288
        let raw = a & 7
        let flag = raw | 2
        let toggled = flag ^ 1
        let shifted = toggled << 3
        let back = shifted >> 3
        let flip = ~back
        let good = raw == 0 && flag == 2 && toggled == 3 && shifted == 24 && back == 3 && flip == -4
        if good {
            return 0
        }
        return 1
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "bitwise ops on ints should type-check: {:?}", diags);
}

#[test]
fn rejects_bitwise_op_on_float() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let a = 1.5
        return (a & 1).to_int()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("matching integer operands")),
        "float & int must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_bitwise_not_on_float() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let a = 1.5
        return (~a).to_int()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("unary Bnot on Float")),
        "unary ~ on a float must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_conversion_to_unknown_width() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let a: i32 = 5
        return a.to_bogus()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "name" && m.contains("no method 'to_bogus'")),
        "unknown conversion must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_sized_width_struct_fields() {
    let src = r#"
struct P { x: u16, y: i32 }
struct S { }
impl S {
    fn f(self) -> Int {
        let p = P { x: 400, y: -5 }
        return p.x.to_int() + p.y.to_int()
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "sized struct fields should type-check: {:?}", diags);
}

#[test]
fn accepts_empty_list_for_list_field() {
    let src = r#"
struct Stack { mut items: List[Int] }
impl Stack {
    fn push(mut self, v: Int) -> Empty {
        self.items.append(v)
    }
    fn pop(mut self) -> Int {
        return self.items.pop()
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let s = Stack { items: [] }
        s.push(1)
        return s.pop()
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "empty list should type List[Int]: {:?}", diags);
}

#[test]
fn rejects_split_with_non_string_delimiter() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let s = "a,b,c"
        let parts = s.split(42)
        return parts.length()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("split delimiter") && m.contains("Int")),
        "split delimiter must be String: {:?}",
        diags
    );
}

#[test]
fn rejects_join_with_non_string_separator() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let parts = ["a", "b"]
        return parts.join(42).length()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("join separator") && m.contains("Int")),
        "join separator must be String: {:?}",
        diags
    );
}

#[test]
fn rejects_pop_on_immutable_list() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let xs: List[Int] = [1, 2, 3]
        return xs.pop()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "mut" && m.contains("pop requires mutable list")),
        "pop on immutable list must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_set_style_map_backed_collection() {
    let src = r#"
struct Set { mut data: Map[Int, Int] }
impl Set {
    fn add(mut self, v: Int) -> Empty {
        self.data.insert(v, 0)
    }
    fn remove(mut self, v: Int) -> Bool {
        return self.data.remove(v)
    }
    fn contains(self, v: Int) -> Bool {
        return self.data.contains(v)
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let s = Set { data: {} }
        s.add(1)
        s.add(2)
        s.remove(1)
        if s.contains(2) { return 0 } else { return 1 }
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "map-backed Set should type-check: {:?}", diags);
}

#[test]
fn rejects_remove_on_immutable_map() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let m = { 1: 10 }
        let res = m.remove(1)
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "mut" && m.contains("remove requires mutable map")),
        "remove on immutable map must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_trait_impl_resolves_statically() {
    let src = r#"
trait Greeter {
    requires self.energy > 0
    ensures self.energy > 0
    fn greet(self, name: String) -> String
}
struct Loud { mut energy: Int }
impl Greeter for Loud {
    requires self.energy > 0
    ensures self.energy > 0
    fn greet(self, name: String) -> String {
        return "HELLO " + name
    }
}
struct S { }
impl S {
    fn run(self) -> Int {
        let a = Loud { energy: 3 }
        let g = a.greet("Ada")
        if g == "HELLO Ada" { return 0 } else { return 1 }
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "trait impl should type-check: {:?}", diags);
}

#[test]
fn rejects_impl_of_unknown_trait() {
    let src = r#"
struct S { }
impl Ghost for S {
    fn f(self) -> Int { return 0 }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "name" && m.contains("unknown trait 'Ghost'")),
        "unknown trait must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_impl_missing_trait_method() {
    let src = r#"
trait Greeter {
    fn greet(self) -> String
}
struct S { }
impl Greeter for S {
    fn run(self) -> Int { return 0 }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("missing method 'greet'")),
        "impl omitting a trait method must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_trait_signature_mismatch() {
    let src = r#"
trait Greeter {
    fn greet(self, name: String) -> String
}
struct S { }
impl Greeter for S {
    fn greet(self, name: Int) -> String { return "x" }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("signature: impl has")),
        "signature mismatch must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_missing_contract_in_trait_impl() {
    let src = r#"
trait Greeter {
    requires self.energy > 0
    fn greet(self) -> Int
}
struct S { mut energy: Int }
impl Greeter for S {
    fn greet(self) -> Int { return 0 }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| {
            c == "contract" && m.contains("must declare the trait's requires contract")
        }),
        "impl dropping the trait's requires must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_trait_impl_on_builtin() {
    let src = r#"
trait Greeter {
    fn greet(self) -> Int
}
impl Greeter for Int {
    fn greet(self) -> Int { return 0 }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("must be a declared struct")),
        "trait impl on a sealed builtin must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_duplicate_trait() {
    let src = "trait T { fn f(self) -> Int }\ntrait T { fn g(self) -> Int }\n";
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "name" && m.contains("trait 'T' is defined twice")),
        "duplicate trait must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_plain_emit_of_actor_message() {
    let src = r#"
actor Worker {
    mut busy: Int
}
impl Worker {
    fn idle(self) -> Int {
        on Start(n: Int) { self.busy = n }
        return 0
    }
}
struct Bad { mut x: Int }
impl Bad {
    fn run(mut self) -> Int {
        emit Start(1)
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "event" && m.contains("use send(handle, Start(...))")),
        "plain emit of an actor message must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_spawn_and_send_of_matching_actor() {
    let src = r#"
actor Counter { mut value: Int }
impl Counter {
    fn idle(mut self) -> Int {
        on Bump(amount: Int) {
            self.value = self.value + amount
        }
        return 0
    }
}
struct Harness { mut seen: Int }
impl Harness {
    fn run(mut self) -> Int {
        let alpha = spawn Counter { value: 0 }
        let sent = send(alpha, Bump(1))
        let both = send(alpha, Bump(1))
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "spawn + matching send must be clean: {:?}",
        diags
    );
}

#[test]
fn rejects_send_of_message_to_wrong_actor() {
    let src = r#"
actor A { mut x: Int }
actor B { mut x: Int }
impl B {
    fn idle(mut self) -> Int {
        on Ping(n: Int) { self.x = n }
        return 0
    }
}
struct Harness { mut seen: Int }
impl Harness {
    fn run(mut self) -> Int {
        let h = spawn A { x: 0 }
        send(h, Ping(1))
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "event" && m.contains("but the handle is for 'A'")),
        "sending B's message to an A handle must be rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_spawn_of_plain_struct() {
    let src = r#"
struct NotActor { mut x: Int }
struct Harness { mut seen: Int }
impl Harness {
    fn run(mut self) -> Int {
        let h = spawn NotActor { x: 1 }
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("cannot spawn non-actor")),
        "spawn of a plain struct must be rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_list_membership_and_shape_builtins() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let xs: List[Int] = [1, 2, 3]
        let hit = xs.contains(2)
        let at = xs.index_of(3)
        let back = xs.reverse()
        let uniq = xs.dedupe()
        let s = "aBc"
        let hi = s.to_upper()
        let lo = s.to_lower()
        let rep = s.repeat(2)
        return xs.length() + back.length()
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(
        diags.len(),
        0,
        "list/string builtins should type-check: {:?}",
        diags
    );
}

#[test]
fn rejects_repeat_with_non_int_count() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let r = "ab".repeat("2")
        return r.length()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("repeat count must be an Int") && m.contains("Str")),
        "repeat count must be Int: {:?}",
        diags
    );
}

#[test]
fn rejects_utf8_method_arg_types() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let a = "x".char_at("nope")
        let b = "x".byte_index_of_char(7)
        let c = "x".char_count(1)
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type"
            && m.contains("char_at index must be an Int")
            && m.contains("Str")),
        "char_at index must be Int: {:?}",
        diags
    );
    assert!(
        diags.iter().any(|(c, m)| c == "type"
            && m.contains("byte_index_of_char argument must be a String")
            && m.contains("Int")),
        "byte_index_of_char argument must be Str: {:?}",
        diags
    );
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "name" && m.contains("no method 'char_count'")),
        "char_count takes no arguments: {:?}",
        diags
    );
}

/// Like `analyze`, but with `--threads 2` semantics (MT5 active).
fn analyze_threaded(src: &str) -> Vec<(String, String)> {
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("parsing failed");
    let mut analyzer = Analyzer::new();
    analyzer.set_threads(2);
    analyzer.check_program(&program);
    analyzer
        .diagnostics
        .iter()
        .map(|d| (d.category.to_string(), d.message.clone()))
        .collect()
}

#[test]
fn rejects_plain_mutable_state_in_threaded_build() {
    // mutable global
    let src = "let mut counter = 0\n";
    let diags = analyze_threaded(src);
    assert!(
        diags.iter().any(|(c, m)| c == "threading"
            && m.contains("mutable global 'counter' is not allowed")),
        "mutable global must be rejected under --threads: {:?}",
        diags
    );
    // ... and the same source is fine without --threads
    let single = analyze(src);
    assert!(
        !single.iter().any(|(c, _)| c == "threading"),
        "single-threaded build must accept mutable globals: {:?}",
        single
    );
}

#[test]
fn rejects_plain_mutable_capture_in_threaded_build() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let mut acc = 0
        let g = | | { acc = acc + 1 }
        return acc
    }
}
"#;
    let diags = analyze_threaded(src);
    assert!(
        diags.iter().any(|(c, m)| c == "threading"
            && m.contains("closure cannot capture mutable variable 'acc'")),
        "mutable capture of a plain local must be rejected under --threads: {:?}",
        diags
    );
    let single = analyze(src);
    assert!(
        !single.iter().any(|(c, _)| c == "threading"),
        "single-threaded build must accept mutable captures: {:?}",
        single
    );
}

#[test]
fn rejects_contains_with_wrong_element_type() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Bool {
        let xs: List[Int] = [1, 2]
        return xs.contains("x")
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("contains element must be Int") && m.contains("Str")),
        "contains element type must match the list: {:?}",
        diags
    );
}

fn analyze_mono(src: &str) -> Vec<(String, String)> {
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("parsing failed");
    let program = crate::monomorphize::monomorphize(&program);
    let mut analyzer = Analyzer::new();
    analyzer.check_program(&program);
    analyzer
        .diagnostics
        .iter()
        .map(|d| (d.category.to_string(), d.message.clone(), d.line, d.col))
        .map(|(c, m, _, _)| (c, m))
        .collect()
}

#[test]
fn accepts_generic_methods_after_monomorphization() {
    let src = r#"
struct Util { }
impl Util {
    fn identity[T](self, x: T) -> T {
        return x
    }
    fn first[T](self, xs: List[T]) -> T {
        return xs[0]
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let u = Util {}
        let r = u.identity[Int](42)
        let xs: List[Int] = [1, 2]
        let f = u.first[Int](xs)
        return r + f
    }
}
"#;
    let diags = analyze_mono(src);
    assert!(diags.is_empty(), "{:?}", diags);
}

#[test]
fn rejects_generic_method_called_with_wrong_arity() {
    let src = r#"
struct Util { }
impl Util {
    fn first[T](self, xs: List[T]) -> T {
        return xs[0]
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let u = Util {}
        let xs: List[Int] = [1, 2]
        return u.first[Int, String](xs)
    }
}
"#;
    let diags = analyze_mono(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "name" && m.contains("no method 'first[Int, String]'") && m.contains("Util")),
        "wrong arity must not clone a method: {:?}",
        diags
    );
}

#[test]
fn rejects_generic_method_call_without_type_args() {
    let src = r#"
struct Util { }
impl Util {
    fn identity[T](self, x: T) -> T {
        return x
    }
}
struct S { }
impl S {
    fn f(self) -> Int {
        let u = Util {}
        return u.identity(42)
    }
}
"#;
    let diags = analyze_mono(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "name" && m.contains("no method 'identity'") && m.contains("Util")),
        "no type args must not clone a method: {:?}",
        diags
    );
}

#[test]
fn interp_format_spec_type_checked() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let i = 42
        let bad = "{i:.2f}"
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("format spec type 'f' requires a Float, got Int")),
        "format f on Int must fail: {:?}",
        diags
    );
}

#[test]
fn interp_format_spec_accepts_float_precision() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let x = 3.5
        let fine = "{x:.2f}"
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "float with .2f must type-check: {:?}",
        diags
    );
}

#[test]
fn pair_loop_binds_map_key_and_value_types() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let m = {"a": 1, "b": 2}
        let mut total = 0
        loop (k, v) in m {
            let kl = k.length()
            total = total + v
        }
        return total
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "pair loop must type k as Str and v as Int: {:?}",
        diags
    );
}

#[test]
fn pair_loop_rejects_non_map_iterable() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let xs = [1, 2, 3]
        loop (k, v) in xs {
        }
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("loop (k, v) iterates a Map")),
        "pair loop over a List must fail: {:?}",
        diags
    );
}

#[test]
fn enumerate_loop_binds_index_and_element() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let xs = ["a", "b"]
        let mut total = 0
        loop (i, x) in xs.enumerate() {
            let n = i + x.length()
            total = total + n
        }
        return total
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "enumerate must bind i as Int and x as Str: {:?}",
        diags
    );
}

#[test]
fn zip_loop_binds_both_element_types() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let xs = [1, 2]
        let ys = ["a", "b"]
        let mut n = 0
        loop (a, b) in xs.zip(ys) {
            n = n + a + b.length()
        }
        return n
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "zip must bind a as Int and b as Str: {:?}",
        diags
    );
}

#[test]
fn enumerate_loop_rejects_non_list_base() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let s = "hello"
        loop (i, x) in s.enumerate() {
        }
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("enumerate() requires a List")),
        "enumerate() over a String must fail: {:?}",
        diags
    );
}

#[test]
fn zip_loop_rejects_non_list_second_arg() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let xs = [1, 2]
        loop (a, b) in xs.zip(5) {
        }
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("zip() requires two Lists")),
        "zip() with a non-list second arg must fail: {:?}",
        diags
    );
}

#[test]
fn accepts_enum_construction_and_exhaustive_match() {
    let src = r#"
enum Shape {
    Circle(Float),
    Rect(Float, Float),
    Empty,
}
struct S { }
impl S {
    fn area(self, s: Shape) -> Float {
        match s {
            Shape::Circle(r) => { return 3.0 * r * r }
            Shape::Rect(w, h) => { return w * h }
            Shape::Empty => { return 0.0 }
        }
    }
    fn f(self) -> Float {
        return self.area(Shape::Rect(2.0, 3.0))
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "enum construction + exhaustive match accepted: {:?}",
        diags
    );
}

#[test]
fn rejects_non_exhaustive_enum_match() {
    let src = r#"
enum Kind { Int(Int), Nil }
struct S { }
impl S {
    fn f(self, k: Kind) -> Int {
        match k {
            Kind::Int(n) => { return n }
        }
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("non-exhaustive match on 'Kind'")),
        "non-exhaustive enum match rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_nested_enum_patterns_in_match() {
    // L7 nested: `Outer::A(Inner::B(x))` binds the inner payload, `_` in a
    // payload slot is a wildcard, a nested unit pattern `Inner::C` binds
    // nothing, and guards can reference nested payload names.
    let src = r#"
enum Kind { Int(Int), Pair(Kind), Nil }
struct S { }
impl S {
    fn f(self, k: Kind) -> Int {
        match k {
            Kind::Pair(Kind::Int(m)) if m > 10 => { return 100 + m }
            Kind::Pair(Kind::Int(m)) => { return m }
            Kind::Pair(Kind::Nil) => { return -2 }
            Kind::Pair(_) => { return -3 }
            Kind::Int(n) => { return n }
            Kind::Nil => { return -1 }
        }
    }
    fn g(self, k: Kind) -> Int {
        match k {
            Kind::Pair(Kind::Pair(Kind::Int(a))) => { return 1000 + a }
            Kind::Pair(Kind::Pair(Kind::Nil)) => { return 7 }
            Kind::Pair(Kind::Int(x)) => { return x }
            Kind::Pair(Kind::Nil) => { return 8 }
            Kind::Pair(_) => { return 9 }
            Kind::Int(n) => { return n }
            Kind::Nil => { return -1 }
        }
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "nested enum patterns accepted: {:?}",
        diags
    );
}

#[test]
fn rejects_non_exhaustive_nested_enum_match() {
    // `Kind::Pair(Kind::Int(n))` covers only the Int inner variant for Pair;
    // Pair and Nil inside that payload must still be covered.
    let src = r#"
enum Kind { Int(Int), Pair(Kind), Nil }
struct S { }
impl S {
    fn f(self, k: Kind) -> Int {
        match k {
            Kind::Pair(Kind::Int(n)) => { return n }
            Kind::Int(n) => { return n }
            Kind::Nil => { return -1 }
        }
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("missing Pair, Nil inside Pair::Kind")),
        "non-exhaustive nested enum match rejected: {:?}",
        diags
    );
}

#[test]
fn state_gate_survives_ungated_impl() {
    // A struct with a state-gated impl AND a plain impl must keep its gate:
    // `impl_gates` is set-once, so the ungated impl cannot clear it.
    let src = r#"
state Door { Closed, Open }
struct Keeper { mut opens: Int }
impl Keeper @ Door::Closed {
    fn open(mut self) { self.transition(Door::Open) }
}
impl Keeper {
    fn click(mut self) { self.opens = self.opens + 1 }
    fn run(self) -> Int {
        let mut k = Keeper { opens: 0 }
        k.click()
        k.open()
        match k.state {
            Door::Closed => { return 1 }
            Door::Open => { return k.opens }
        }
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "state"),
        "state gate must survive an ungated impl: {:?}",
        diags
    );
}

#[test]
fn rejects_enum_variant_arity_mismatch() {
    let src = r#"
enum Kind { Int(Int) }
struct S { }
impl S {
    fn f(self) -> Int {
        let k = Kind::Int(1, 2)
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("expects 1 payload argument, got 2")),
        "variant arity mismatch rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_enum_variant_payload_type_mismatch() {
    let src = r#"
enum Kind { Int(Int) }
struct S { }
impl S {
    fn f(self) -> Int {
        let k = Kind::Int("nope")
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("payload 0: expected Int")),
        "variant payload type mismatch rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_unknown_enum_variant() {
    let src = r#"
enum Kind { Int(Int) }
struct S { }
impl S {
    fn f(self) -> Int {
        let k = Kind::Float(1.0)
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("enum 'Kind' has no variant 'Float'")),
        "unknown variant rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_match_guards() {
    let src = r#"
struct S { }
impl S {
    fn classify(self, n: Int) -> Int {
        match n {
            x if x < 0 => { return 1 }
            x if x == 0 => { return 2 }
            _ => { return 3 }
        }
    }
    fn f(self) -> Int {
        return self.classify(-1) + self.classify(0) + self.classify(5)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "guarded matches accepted: {:?}",
        diags
    );
}

#[test]
fn accepts_range_patterns() {
    let src = r#"
struct S { }
impl S {
    fn band(self, n: Int) -> Int {
        match n {
            0..10 => { return 1 }
            10..20 => { return 2 }
            _ => { return 3 }
        }
    }
    fn f(self) -> Int {
        return self.band(5) + self.band(15) + self.band(99)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "range patterns accepted: {:?}",
        diags
    );
}

#[test]
fn accepts_enum_alternatives_with_bindings() {
    let src = r#"
enum Kind { Int(Int), Str(String) }
struct S { }
impl S {
    fn f(self, k: Kind) -> Int {
        match k {
            Kind::Int(n) | Kind::Str(s) => { return 7 }
        }
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().all(|(c, _)| c != "type"),
        "enum | alternatives accepted: {:?}",
        diags
    );
}

#[test]
fn rejects_non_bool_match_guard() {
    let src = r#"
struct S { }
impl S {
    fn f(self, n: Int) -> Int {
        match n {
            x if n => { return 1 }
            _ => { return 2 }
        }
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("match guard must be Bool")),
        "non-Bool guard rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_range_pattern_on_non_int_scrutinee() {
    let src = r#"
struct S { }
impl S {
    fn f(self, s: String) -> Int {
        match s {
            0..5 => { return 1 }
            _ => { return 2 }
        }
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("range pattern requires an Int scrutinee")),
        "range over String rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_scalar_export_fns() {
    let src = r#"
extern "C" fn simple_multiply(a: Int, b: Int) -> Int
struct Calc { factor: Int }
impl Calc {
    fn apply(self, x: Int) -> Int {
        return x * self.factor
    }
}
export fn aegis_add(a: Int, b: Int) -> Int {
    return a + b
}
export fn aegis_scale(x: Int) -> Int {
    let c = Calc { factor: simple_multiply(2, 3) }
    return c.apply(x)
}
export fn aegis_touch(x: u32) {
    let y = x
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn accepts_c_callback_params() {
    // I5: an extern fn may declare a C function pointer (`fn(...) -> R`)
    // param. A closure literal is checked against the declared signature.
    let src = r#"
extern "C" fn cb_apply(f: fn(Int, Int) -> Int, a: Int, b: Int) -> Int
extern "C" fn cb_store(f: fn(Int) -> Int)
extern "C" fn cb_f64(f: fn(Float, Float) -> Float, a: Float, b: Float) -> Float
extern "C" fn cb_str(f: fn(Str) -> Int, s: Str) -> Int
struct Suite { }
impl Suite {
    fn run(self) -> Int {
        let k = 100
        let a = cb_apply(|a, b: Int| a * k + b, 3, 4)
        cb_store(|x: Int| x * 2)
        let f = cb_f64(|x, y: Float| x * 10.0 + y, 3.0, 4.0)
        let n = cb_str(|s: Str| s.length(), "hey")
        return a + n
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn rejects_c_callback_signature_mismatch() {
    let src = r#"
extern "C" fn cb_apply(f: fn(Int, Int) -> Int, a: Int, b: Int) -> Int
struct Suite { }
impl Suite {
    fn run(self) -> Int {
        let a = cb_apply(|a: Int, b: Float| 1, 3, 4)
        return a
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("does not match declared")),
        "signature mismatch rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_non_lambda_c_callback_argument() {
    let src = r#"
extern "C" fn cb_apply(f: fn(Int, Int) -> Int, a: Int, b: Int) -> Int
struct Suite { }
impl Suite {
    fn run(self) -> Int {
        let g = |a: Int, b: Int| a + b
        let r = cb_apply(g, 3, 4)
        return r
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("needs a closure literal")),
        "closure-value argument rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_non_scalar_c_callback_signature() {
    let src = r#"
extern "C" fn cbad(f: fn(List[Int]) -> Int) -> Int
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("C callback parameter types must be scalars")),
        "container callback param rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_extern_struct_abi() {
    // I6: `extern struct` declares a C-layout struct usable both as an
    // extern by-value param and through `out name: T` (T* written by C).
    // Field sets are restricted to C scalars, Handles, and nested extern
    // structs, and C computes the layout.
    let src = r#"
extern struct Point { x: Int, y: Int }
extern struct Box { origin: Point, w: Int, h: Int }
extern struct Node { data: Int, next: Handle[Node] }
extern struct Stats { size: Int, mode: u32, mtime: Int }
extern "C" fn pnt_sum(a: Point, b: Point) -> Int
extern "C" fn box_area(b: Box) -> Int
extern "C" fn pnt_mul(out p: Point, k: Int) -> Empty
extern "C" fn file_info(path: Str, out st: Stats) -> Int
extern "C" fn node_ring() -> Handle[Node]
struct Suite { }
impl Suite {
    fn run(self) -> Int {
        let a = Point { x: 3, y: 4 }
        let b = Point { x: 10, y: 20 }
        let s = pnt_sum(a, b) + pnt_sum(Point { x: 1, y: 2 }, Point { x: 3, y: 4 })
        pnt_mul(out p, 10)
        file_info("anything", out st)
        let n = Node { data: 5, next: node_ring() }
        let bx = Box { origin: Point { x: 1, y: 2 }, w: 10, h: 20 }
        return s + box_area(bx) + p.x + st.mtime + n.data
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn rejects_container_extern_struct_field() {
    let src = r#"
extern struct Rec { tags: List[Int] }
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type"
            && m.contains("extern struct field 'tags' of 'Rec' must be a C scalar")
            && m.contains("got List(Int)")),
        "container field rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_c_struct_return_by_value() {
    // I9: a C-layout extern struct may be returned by value (the aggregate
    // ABI: registers when it fits, else a hidden struct-return pointer). The
    // result binds like any struct local and flows back into a by-value param.
    let src = r#"
extern struct Point { x: Int, y: Int }
extern struct Box { origin: Point, w: Int, h: Int }
extern "C" fn pnt_make(x: Int, y: Int) -> Point
extern "C" fn box_make(origin: Point, w: Int, h: Int) -> Box
struct Suite { }
impl Suite {
    fn run(self) -> Int {
        let p = pnt_make(1, 2)
        let b = box_make(p, 3, 4)
        return p.x + b.w + b.origin.y
    }
}
"#;
    let diags = analyze(src);
    assert_eq!(diags.len(), 0, "C-struct return accepted: {:?}", diags);
}

#[test]
fn rejects_non_c_struct_return_by_value() {
    // I9: a normal (non-extern) Aegis struct has a compiler-defined layout, so
    // an extern fn may not return it by value.
    let src = r#"
struct Inner { v: Int }
extern "C" fn get_inner() -> Inner
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type"
            && m.contains("may return only a C-layout extern struct by value")
            && m.contains("got 'Inner'")),
        "non-C struct return rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_mut_or_pub_extern_struct_field() {
    let src = "extern struct P { mut x: Int }\n";
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("extern struct field 'x' of 'P' may not be 'mut' or 'pub'")),
        "mut extern field rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_non_extern_struct_inside_extern_struct() {
    let src = r#"
struct Inner { v: Int }
extern struct Outer { inner: Inner }
"#;
    let diags = analyze(src);
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type"
                && m.contains("extern struct field 'inner' of 'Outer' must be a C scalar")
                && m.contains("got Named(\"Inner\")")),
        "nested Aegis struct rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_non_scalar_export_param() {
    let src = "export fn aegis_greet(name: String) -> Int {\n  return 1\n}\n";
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type"
            && m.contains("export fn 'aegis_greet' param 'name' must be a C-marshalable scalar")
            && m.contains("Str")),
        "String param rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_non_scalar_export_return() {
    let src = "struct Box { v: Int }\nexport fn aegis_make(x: Int) -> Box {\n  return Box { v: x }\n}\n";
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type"
            && m.contains("export fn 'aegis_make' must return a C-marshalable scalar")),
        "struct return rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_duplicate_export_fn() {
    let src = "export fn aegis_add(a: Int) -> Int {\n  return a\n}\n\
               export fn aegis_add(a: Int, b: Int) -> Int {\n  return a\n}\n";
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "name" && m.contains("redeclared with a different signature")),
        "duplicate export rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_export_fn_colliding_with_extern_fn() {
    let src = "extern \"C\" fn aegis_add(a: Int) -> Int\n\
               export fn aegis_add(a: Int) -> Int {\n  return a\n}\n";
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "name" && m.contains("collides with extern fn 'aegis_add'")),
        "extern collision rejected: {:?}",
        diags
    );
}

#[test]
fn export_fn_return_is_type_checked() {
    let src = "export fn aegis_add(a: Int) -> Int {\n  return \"nope\"\n}\n";
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("return type mismatch")),
        "bad return type rejected: {:?}",
        diags
    );
}
#[test]
fn accepts_handle_round_trip_and_null_checks() {
    let src = r#"
extern "C" fn open_db(path: Handle[Db]) -> Handle[Db]
extern "C" fn close_db(h: Handle[Db]) -> Empty
struct S { }
impl S {
    fn f(self, h: Handle[Db]) -> Bool {
        let e: Handle[Db] = null
        if e == null {
            return true
        }
        close_db(h)
        return h != null
    }
}
"#;
    assert!(analyze(src).is_empty(), "valid handle program: {:?}", analyze(src));
}

#[test]
fn rejects_mixing_handle_tags() {
    let src = r#"
extern "C" fn open_db(path: Handle[Db]) -> Handle[Db]
extern "C" fn close_file(h: Handle[File]) -> Empty
struct S { }
impl S {
    fn f(self, h: Handle[Db]) -> Empty {
        close_file(h)
        return
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type"
            && m.contains("expected Handle(\"File\")")
            && m.contains("got Handle(\"Db\")")),
        "tag mismatch rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_comparing_handles_of_different_tags() {
    let src = r#"
struct S { }
impl S {
    fn f(self, a: Handle[Db], b: Handle[File]) -> Bool {
        return a == b
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("cannot compare")),
        "cross-tag comparison rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_reading_a_field_through_a_handle() {
    let src = r#"
struct S { }
impl S {
    fn f(self, h: Handle[Db]) -> Int {
        return h.rows
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "opaque" && m.contains("is opaque: cannot read field 'rows'")),
        "field read rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_ordering_handles() {
    let src = r#"
struct S { }
impl S {
    fn f(self, a: Handle[Db], b: Handle[Db]) -> Bool {
        return a < b
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("cannot order handles with Lt")),
        "ordering rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_null_without_a_handle_context() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let x = null
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("null needs a handle annotation")),
        "unannotated null rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_null_assigned_to_a_non_handle() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let x: Int = null
        return x
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("type mismatch for 'x'")),
        "null as Int rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_null_inside_a_list() {
    let src = r#"
struct S { }
impl S {
    fn f(self, h: Handle[Db]) -> Int {
        let l = [h, null]
        return 0
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("null in a list needs an annotated handle element")),
        "null in a list rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_out_param_binds_and_reads_back() {
    let src = r#"
extern "C" fn db_open(path: Str, out db: Handle[Db]) -> Int
extern "C" fn db_tag(db: Handle[Db]) -> Int
struct S { }
impl S {
    fn f(self) -> Int {
        let rc = db_open("x", out db)
        if rc != 0 {
            return 1
        }
        if db == null {
            return 2
        }
        return db_tag(db)
    }
}
"#;
    assert!(analyze(src).is_empty(), "valid out-param program: {:?}", analyze(src));
}

#[test]
fn accepts_multiple_out_params_in_one_call() {
    let src = r#"
extern "C" fn prep(w: Str, out s: Handle[Stmt], out tail: Handle[Rest]) -> Int
extern "C" fn stmt_tag(s: Handle[Stmt]) -> Int
struct S { }
impl S {
    fn f(self) -> Int {
        let rc = prep("select", out s, out t)
        if rc != 0 {
            return 1
        }
        let a = stmt_tag(s)
        if t == null {
            return 2
        }
        return a
    }
}
"#;
    assert!(analyze(src).is_empty(), "two out args: {:?}", analyze(src));
}

#[test]
fn accepts_out_scalar_and_str_params() {
    let src = r#"
extern "C" fn grab(mut n: u32, out got: u32) -> Int
extern "C" fn last_err(out msg: Str) -> Int
struct S { }
impl S {
    fn f(self, mut n: u32) -> Int {
        let a = grab(n, out got)
        let b = last_err(out msg)
        return a + b
    }
}
"#;
    assert!(analyze(src).is_empty(), "scalar/str out params: {:?}", analyze(src));
}

#[test]
fn rejects_value_passed_to_out_param() {
    let src = r#"
extern "C" fn db_open(path: Str, out db: Handle[Db]) -> Int
struct S { }
impl S {
    fn f(self) -> Int {
        let h: Handle[Db] = null
        return db_open("x", h)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("out param 1") && m.contains("out name")),
        "value to out param rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_out_argument_on_non_out_param() {
    let src = r#"
extern "C" fn db_tag(db: Handle[Db]) -> Int
struct S { }
impl S {
    fn f(self) -> Int {
        return db_tag(out h)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("is not an out param")),
        "out on plain param rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_out_param_in_method_signature() {
    let src = r#"
struct S { }
impl S {
    fn f(self, out x: Int) -> Int {
        return x
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("cannot be an out param")),
        "out in a method rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_stray_out_argument_outside_a_call() {
    let src = r#"
struct S { }
impl S {
    fn f(self) -> Int {
        let q = out y
        return q
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("only valid directly inside an extern call")),
        "stray out rejected: {:?}",
        diags
    );
}

#[test]
fn rejects_out_binding_used_before_its_statement() {
    let src = r#"
extern "C" fn db_open(path: Str, out db: Handle[Db]) -> Int
struct S { }
impl S {
    fn f(self) -> Int {
        let b = db
        let rc = db_open("x", out db)
        return rc
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "name" && m.contains("db")),
        "out var not visible before its call: {:?}",
        diags
    );
}

#[test]
fn rejects_out_param_of_non_slot_type() {
    let src = r#"
extern "C" fn f(out xs: List[Int]) -> Int
struct S { }
impl S {
    fn g(self) -> Int {
        return f(out xs)
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter().any(|(c, m)| c == "type" && m.contains("out param") && m.contains("must be a scalar")),
        "out List rejected: {:?}",
        diags
    );
}

#[test]
fn accepts_bare_struct_as_container_element() {
    let src = r#"
struct Pt { x: Int }
struct S { }
impl S {
    fn f(self) -> Int {
        let mut xs: List[Pt] = []
        xs.append(Pt { x: 1 })
        let p = xs[0]
        return p.x
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.is_empty(),
        "bare struct list element now accepted: {:?}",
        diags
    );
}

#[test]
fn accepts_enum_as_container_element() {
    let src = r#"
enum Json {
    Num(Int),
    Arr(List[Json])
}
struct S { }
impl S {
    fn f(self) -> Int {
        let mut xs: List[Json] = []
        xs.append(Json::Num(1))
        return xs.length()
    }
}
"#;
    let diags = analyze(src);
    assert!(diags.is_empty(), "enum list elements accepted: {:?}", diags);
}

#[test]
fn rejects_if_branch_let_use_after_the_branch() {
    let src = r#"
struct S { }
impl S {
    fn f(mut self) {
        if true {
            let inner: List[Int] = [1, 2]
            let n = inner.length()
        }
        let m = inner.length()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter()
            .any(|(c, m)| c == "name" && m.contains("undefined variable 'inner'")),
        "branch-local let must not leak: {:?}",
        diags
    );
}

#[test]
fn rejects_loop_body_let_use_after_the_loop() {
    let src = r#"
struct S { }
impl S {
    fn f(mut self) {
        loop {
            let inner: List[Int] = [1]
            let n = inner.length()
            break
        }
        let m = inner.length()
    }
}
"#;
    let diags = analyze(src);
    assert!(
        diags.iter()
            .any(|(c, m)| c == "name" && m.contains("undefined variable 'inner'")),
        "loop-body let must not leak: {:?}",
        diags
    );
}

#[test]
fn accepts_block_scoped_shadowing() {
    let src = r#"
struct S { }
impl S {
    fn f(mut self) {
        let xs: List[Int] = [1, 2]
        if true {
            let xs: List[Int] = [1, 2, 3, 4]
            let n1 = xs.length()
        }
        let n2 = xs.length()
        loop {
            let ys: List[Int] = [7]
            let n4 = ys.length()
            break
        }
        let n5 = xs.length()
    }
}
"#;
    let diags = analyze(src);
    assert!(diags.is_empty(), "block-scoped shadowing accepted: {:?}", diags);
}

#[test]
fn accepts_actor_id_on_actor_and_rejects_other_types() {
    let ok = analyze(
        r#"
actor Counter { mut value: Int }
impl Counter { fn create() -> Int { return 0 } }
struct Suite {}
impl Suite {
    fn run(self) -> Int {
        let a = spawn Counter { value: 0 }
        let n: Int = actor_id(a)
        return n
    }
}
"#,
    );
    assert!(ok.is_empty(), "actor_id on actor accepted: {:?}", ok);

    let bad = analyze(
        r#"
struct Suite {}
impl Suite { fn run(self) -> Int { let n = actor_id(1); return n } }
"#,
    );
    assert!(
        bad.iter().any(|(c, m)| c == "type" && m.contains("actor_id argument must be an actor")),
        "actor_id rejects non-actor: {:?}",
        bad
    );
}
#[test]
fn region_string_escape_is_promoted() {
    let diags = analyze(
        r#"
struct Suite {}
impl Suite {
    fn run(self) -> Int {
        let mut kept = ""
        region {
            let s = "ab".repeat(3)
            kept = s
        }
        return kept.length()
    }
}
"#,
    );
    assert!(
        diags.iter().all(|(c, _)| c != "region"),
        "a Str escape must be promoted, not rejected: {:?}",
        diags
    );
}

#[test]
fn region_list_string_escape_is_promoted() {
    let diags = analyze(
        r#"
struct Suite {}
impl Suite {
    fn run(self) -> Int {
        let mut kept: List[Str] = []
        region {
            let parts = "a,b".split(",")
            kept = parts
        }
        return kept.length()
    }
}
"#,
    );
    assert!(
        diags.iter().all(|(c, _)| c != "region"),
        "a List[Str] escape must be promoted element-wise: {:?}",
        diags
    );
}

#[test]
fn region_option_element_list_escape_is_rejected() {
    let diags = analyze(
        r#"
struct Suite {}
impl Suite {
    fn run(self) -> Int {
        let mut leaked: List[Option[Str]] = []
        region {
            let s = "a".repeat(1)
            let items: List[Option[Str]] = [some(s)]
            leaked = items
        }
        return leaked.length()
    }
}
"#,
    );
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "region" && m.contains("escapes into 'leaked'")),
        "Option container slots are stack wrappers and must be rejected: {:?}",
        diags
    );
}

#[test]
fn region_struct_escape_is_promoted() {
    let diags = analyze(
        r#"
struct Pair { label: Str, count: Int }
struct Suite {}
impl Suite {
    fn run(self) -> Int {
        let mut p = Pair { label: "", count: 0 }
        region {
            let s = "ab".repeat(2)
            p = Pair { label: s, count: 2 }
        }
        return p.label.length()
    }
}
"#,
    );
    assert!(
        diags.iter().all(|(c, _)| c != "region"),
        "a struct of copyable fields must be promoted: {:?}",
        diags
    );
}

#[test]
fn region_call_argument_is_promoted() {
    let diags = analyze(
        r#"
struct Suite {}
impl Suite {
    fn run(self) -> Int {
        let mut out: List[Str] = []
        region {
            let s = "ab".repeat(2)
            out.append(s)
        }
        return out.length()
    }
}
"#,
    );
    assert!(
        diags.iter().all(|(c, _)| c != "region"),
        "a promotable Ident argument must be promoted, not rejected: {:?}",
        diags
    );
}

#[test]
fn region_non_promotable_argument_is_rejected() {
    let diags = analyze(
        r#"
struct Suite {}
impl Suite {
    fn run(self) -> Int {
        let mut opts: List[Option[Str]] = []
        region {
            let s = "ab".repeat(2)
            let items: List[Option[Str]] = [some(s)]
            opts.append(items)
        }
        return opts.length()
    }
}
"#,
    );
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "region" && m.contains("escapes through call to 'append'")),
        "a non-promotable Ident argument must be rejected: {:?}",
        diags
    );
}

#[test]
fn match_expression_arms_must_agree() {
    let diags = analyze(
        r#"
struct S {}
impl S {
    fn f(self) -> Int {
        let x = match 1 {
            1 => "one"
            _ => 0
        }
        return 0
    }
}
"#,
    );
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("incompatible")),
        "mismatched arm types must be rejected: {:?}",
        diags
    );
}

#[test]
fn match_expression_over_enum_must_be_exhaustive() {
    let diags = analyze(
        r#"
enum E { A, B }
struct S {}
impl S {
    fn f(self, e: E) -> Int {
        return match e { E::A => 1 }
    }
}
"#,
    );
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("non-exhaustive")),
        "a missing enum variant must be reported: {:?}",
        diags
    );
}

#[test]
fn match_expression_accepts_payload_bindings() {
    let diags = analyze(
        r#"
struct S {}
impl S {
    fn f(self, o: Option[Int]) -> Int {
        return match o {
            some(v) => v
            none => 0
        }
    }
}
"#,
    );
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn if_expression_yields_branch_type() {
    let diags = analyze(
        r#"
struct S {}
impl S {
    fn f(self) -> Int {
        let x = if true { 1 } else { 2 }
        return x
    }
}
"#,
    );
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn if_expression_requires_matching_branch_types() {
    let diags = analyze(
        r#"
struct S {}
impl S {
    fn f(self) -> Int {
        let x = if true { 1 } else { "no" }
        return 0
    }
}
"#,
    );
    assert!(
        diags
            .iter()
            .any(|(c, m)| c == "type" && m.contains("if branches have incompatible types")),
        "mismatched if branches must be reported: {:?}",
        diags
    );
}

#[test]
fn if_value_without_else_is_a_parse_error() {
    let src = "struct S { }\nimpl S { fn f(self) -> Int { let x = if true { 1 }\nreturn x } }\n";
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = Parser::new(tokens);
    let err = parser.parse_program().expect_err("missing else must not parse");
    assert!(err.message.contains("needs an 'else'"), "got: {}", err.message);
}

#[test]
fn block_arm_yields_its_tail_expression() {
    let diags = analyze(
        r#"
struct S {}
impl S {
    fn f(self) -> Int {
        let x = match 1 {
            0 => 10
            _ => {
                let base = 20
                base + 2
            }
        }
        return x
    }
}
"#,
    );
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn region_expression_promotes_str_tail() {
    let diags = analyze(
        r#"
struct S {}
impl S {
    fn f(self) -> Str {
        let s = region {
            let part = "he" + "llo"
            part
        }
        return s
    }
}
"#,
    );
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}

#[test]
fn region_expression_tail_type_flows_out() {
    let diags = analyze(
        r#"
struct S {}
impl S {
    fn f(self) -> Int {
        let n: Int = region {
            let base = 7
            base * 2
        }
        return n
    }
}
"#,
    );
    assert_eq!(diags.len(), 0, "unexpected diagnostics: {:?}", diags);
}
