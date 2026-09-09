mod ast;
mod codegen;
mod lexer;
mod parser;
mod semantic;
mod token;

use std::env;
use std::fs;
use std::process;

use lexer::Lexer;
use parser::Parser;
use semantic::Analyzer;

#[cfg(test)]
mod frontend_tests;

#[cfg(test)]
mod semantic_tests;

fn main() {
    let args: Vec<String> = env::args().collect();

    let mut input_file: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("aegis-compiler v0.1");
                println!("Usage: aegis [options] <file.aegis>");
                println!("  --help            Show this help");
                println!("  --backend-check   Exercise the LLVM backend and report status");
                println!("(Phase 1-2: lexing, parsing, semantic analysis; Phase 3: LLVM backend)");
                return;
            }
            "--backend-check" => {
                run_backend_check();
                return;
            }
            _ => {
                if args[i].starts_with('-') {
                    eprintln!("unknown option: {}", args[i]);
                    process::exit(1);
                } else {
                    input_file = Some(args[i].clone());
                }
            }
        }
        i += 1;
    }

    let Some(file) = input_file else {
        eprintln!("error: no input file");
        process::exit(1);
    };

    let source = match fs::read_to_string(&file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: could not read '{}': {}", file, e);
            process::exit(1);
        }
    };

    let mut lexer = Lexer::new(&source);
    let tokens = match lexer.tokenize() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("lex error at {}:{}: {}", e.line, e.col, e.message);
            process::exit(1);
        }
    };

    let mut parser = Parser::new(tokens);
    let program = match parser.parse_program() {
        Ok(program) => program,
        Err(e) => {
            eprintln!("parse error at {}:{}: {}", e.line, e.col, e.message);
            process::exit(1);
        }
    };

    println!("Parsed {} top-level items", program.items.len());

    let mut analyzer = Analyzer::new();
    analyzer.check_program(&program);
    for d in &analyzer.diagnostics {
        eprintln!(
            "semantic error [{}] at {}:{}: {}",
            d.category, d.line, d.col, d.message
        );
    }
    if !analyzer.diagnostics.is_empty() {
        process::exit(1);
    }
    println!("Semantic analysis passed ({} checks)", analyzer.checks);
}

fn run_backend_check() {
    match codegen::check_backend() {
        Ok((ir, obj_bytes)) => {
            println!("LLVM backend OK (inkwell llvm22-1, LLVM 22.1.8)");
            println!("emitted object: {} bytes", obj_bytes);
            println!("sample IR:\n{}", ir);
        }
        Err(e) => {
            eprintln!("LLVM backend error: {}", e);
            process::exit(1);
        }
    }
}
