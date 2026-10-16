// Offline fuzz smoke: drive the lexer -> parser -> semantic pipeline over a
// corpus of hand-written edge cases plus deterministic byte/character
// mutations and pseudo-random token soup, asserting the frontend never panics
// (errors are fine). This is the offline stand-in for cargo-fuzz until the
// fuzz harness can be installed; it guards the same "no panic on bad input"
// property.

use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::semantic::Analyzer;
use std::panic::{catch_unwind, AssertUnwindSafe};

fn drive(src: &str) {
    let mut lexer = Lexer::new(src);
    let tokens = match lexer.tokenize() {
        Ok(t) => t,
        Err(_) => return,
    };
    let program = {
        let mut parser = Parser::new(tokens);
        match parser.parse_program() {
            Ok(p) => p,
            Err(_) => return,
        }
    };
    let mut analyzer = Analyzer::new();
    analyzer.check_program(&program);
}

fn assert_no_panic(src: &str) {
    let r = catch_unwind(AssertUnwindSafe(|| drive(src)));
    assert!(r.is_ok(), "frontend panicked on input: {:?}", src);
}

fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

const SEEDS: &[&str] = &[
    "",
    "\n\n\n",
    "// only a comment",
    "/* unterminated block comment",
    "\"unterminated string",
    "struct",
    "struct S",
    "struct S {",
    "struct S { mut }",
    "struct S { x: }",
    "struct S { x: Int,",
    "impl",
    "impl S",
    "impl S {",
    "impl S { fn f(self) }",
    "impl S { fn f(self) -> Int { return } }",
    "fn top_level() {}",
    "let x = 1",
    "let = 1",
    "let x =",
    "let x = )",
    "if",
    "if {",
    "if x { } else {",
    "loop { break",
    "loop { continue",
    "match x {",
    "match x { _ => { }",
    "match { }",
    "return",
    "return 1",
    "@module",
    "@module ",
    "::",
    "::::",
    "-> => :: : ;",
    "{{{{{{{{{{",
    "}}}}}}}}}}",
    "((((((((((",
    "))))))))))",
    "[[[[[[[[[[",
    "]]]]]]]]]]",
    "0x",
    "0b",
    "1e",
    "1e+",
    ".5.",
    "99999999999999999999999999999",
    "1.2.3.4",
    "struct S { mut x: Int }\nimpl S { fn f(mut self) { let x = 1\nx = 2 } }",
    "struct S { mut x: Int }\nimpl S { fn f(mut self) -> Result[Empty, Error] { return ok } }",
    "enum E { A, B(Int), }\nstruct S {}\nimpl S { fn f(self, e: E) -> Int { match e { E::A => { return 0 } E::B(n) => { return n } } } }",
    "struct S {}\nimpl S { fn f(self) { let xs: List[Int] = [1, 2, 3]\nlet m: Map[String, Int] = {}\nm.insert(\"a\", 1) } }",
    "struct S {}\nimpl S { fn f(self) { let s = \"abc\"\nlet c = s[0] } }",
    "\u{0}\u{1}\u{2}\u{3}\u{7f}",
    "\u{feff}struct S {}",
    "\u{4e2d}\u{6587}",
    "self self self",
    "old(old(old(1)))",
    "requires ensures old",
];

const INTERESTING: &[char] = &[
    '\0', '\n', '\r', '\t', ' ', '"', '\'', '\\', '{', '}', '(', ')', '[', ']', '<', '>', ':', ';',
    ',', '.', '-', '+', '*', '/', '=', '!', '&', '|', '^', '~', '#', '@', '%', '_', '?', 'a', 'Z',
    '0', '9',
];

const TOKENS: &[&str] = &[
    "struct", "enum", "impl", "trait", "fn", "let", "mut", "if", "else", "loop", "match", "return",
    "break", "continue", "self", "->", "=>", "::", ":", "{", "}", "(", ")", "[", "]", ",", ".",
    "List", "Map", "Result", "Empty", "Error", "Int", "String", "old", "requires", "\"s\"", "1",
];

#[test]
fn frontend_never_panics_on_seed_corpus() {
    for s in SEEDS {
        assert_no_panic(s);
    }
}

#[test]
fn frontend_never_panics_on_single_char_replace() {
    for &seed in SEEDS {
        let chars: Vec<char> = seed.chars().collect();
        if chars.is_empty() {
            for c in INTERESTING {
                assert_no_panic(&c.to_string());
            }
            continue;
        }
        for pos in 0..chars.len() {
            for &c in INTERESTING {
                let mut m = chars.clone();
                m[pos] = c;
                let s: String = m.into_iter().collect();
                assert_no_panic(&s);
            }
        }
    }
}

#[test]
fn frontend_never_panics_on_truncation() {
    for &seed in SEEDS {
        let chars: Vec<char> = seed.chars().collect();
        for end in 0..chars.len() {
            let s: String = chars[..end].iter().collect();
            assert_no_panic(&s);
        }
    }
}

#[test]
fn frontend_never_panics_on_token_soup() {
    let mut state: u64 = 0x1234_5678_9abc_def0;
    for _ in 0..600 {
        let n = 1 + (next(&mut state) >> 8) as usize % 40;
        let mut soup = String::new();
        for _ in 0..n {
            let t = TOKENS[(next(&mut state) >> 16) as usize % TOKENS.len()];
            soup.push_str(t);
            soup.push(if (next(&mut state) >> 24) & 1 == 0 { ' ' } else { '\n' });
        }
        assert_no_panic(&soup);
    }
}
