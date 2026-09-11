//! aegis-fix: Phase 4 agentic fix loop.
//!
//! Runs the compiler in --json mode, applies one deterministic repair per
//! round, and recompiles until the program is clean or no rule applies.
//! Exit 0 = fixed, 1 = unfixed (remaining diagnostics printed as JSON).

#[path = "../repair.rs"]
mod repair;

use std::path::PathBuf;
use std::process::exit;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut compiler_exe: Option<String> = None;
    let mut max_rounds = repair::MAX_ROUNDS;
    let mut input: Option<String> = None;
    let mut write_back = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--compiler" => {
                i += 1;
                if i < args.len() {
                    compiler_exe = Some(args[i].clone());
                }
            }
            "--max-rounds" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    max_rounds = v;
                }
            }
            "--write" => write_back = true,
            "-h" | "--help" => {
                println!(
                    "usage: aegis-fix [--compiler <exe>] [--max-rounds N] [--write] <broken.aegis>"
                );
                println!("  --write   write the repaired source back to the input file when fixed");
                return;
            }
            a if a.starts_with('-') => {
                eprintln!("unknown option: {}", a);
                exit(2);
            }
            a => input = Some(a.to_string()),
        }
        i += 1;
    }

    let Some(file) = input else {
        eprintln!("error: no input file");
        exit(2);
    };
    let path = PathBuf::from(&file);
    let comp = repair::find_compiler(compiler_exe.as_deref());

    match repair::run_fix_loop(&comp, &path, max_rounds) {
        Ok(result) if result.fixed => {
            if write_back {
                std::fs::write(&path, &result.final_source)
                    .unwrap_or_else(|e| {
                        eprintln!("warning: could not write repaired source: {}", e)
                    });
            }
            println!("FIXED after {} round(s) (phase: {})", result.rounds, result.final_phase);
            exit(0);
        }
        Ok(result) => {
            println!(
                "UNFIXED after {} round(s) (phase: {}, {} diagnostic(s) remaining)",
                result.rounds,
                result.final_phase,
                result.remaining.len()
            );
            for d in &result.remaining {
                println!("  [{}] at {}:{}: {}", d.code, d.line, d.col, d.message);
            }
            exit(1);
        }
        Err(e) => {
            eprintln!("error: {}", e);
            exit(2);
        }
    }
}