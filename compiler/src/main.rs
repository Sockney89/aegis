mod ast;
mod lexer;
mod parser;
mod token;

use std::env;
use std::fs;
use std::process;

use lexer::Lexer;
use parser::Parser;

#[cfg(test)]
mod frontend_tests;

fn main() {
    let args: Vec<String> = env::args().collect();

    let mut input_file: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("aegis-compiler v0.1");
                println!("Usage: aegis [options] <file.aegis>");
                println!("  --help   Show this help");
                println!("(Phase 1: lexing & parsing only)");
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
    match parser.parse_program() {
        Ok(program) => {
            println!("Parsed {} top-level items", program.items.len());
            for item in &program.items {
                println!("  {:?}", item);
            }
        }
        Err(e) => {
            eprintln!("parse error at {}:{}: {}", e.line, e.col, e.message);
            process::exit(1);
        }
    }
}
