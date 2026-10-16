#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(src) = std::str::from_utf8(data) {
        let mut lexer = compiler::lexer::Lexer::new(src);
        if let Ok(tokens) = lexer.tokenize() {
            let mut parser = compiler::parser::Parser::new(tokens);
            if let Ok(program) = parser.parse_program() {
                let mut analyzer = compiler::semantic::Analyzer::new();
                analyzer.check_program(&program);
            }
        }
    }
});
