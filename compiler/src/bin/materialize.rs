//! aegis-mat: S4 materializer.
//!
//! Reads a JSON-lines wire stream (`compiler --ast-json` chunks) from stdin and
//! materializes it into the workspace: `src/<module>.ag`, untagged -> `src/root.ag`.
//! With `--sync` it also writes an explicit SYNC snapshot manifest.
//!
//! Usage: aegis-mat <workspace-dir> [--sync] < stream.jsonl

#[path = "../ast.rs"]
mod ast;

#[path = "../fmt.rs"]
mod fmt;

#[path = "../materialize.rs"]
mod materialize;

use std::io::Read;
use std::process::exit;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut root: Option<String> = None;
    let mut sync = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--sync" => sync = true,
            s if s.starts_with('-') => {
                eprintln!("aegis-mat: unknown option: {}", args[i]);
                exit(2);
            }
            _ => root = Some(args[i].clone()),
        }
        i += 1;
    }
    let Some(root) = root else {
        eprintln!("aegis-mat: usage: aegis-mat <workspace-dir> [--sync] < stream.jsonl");
        exit(2);
    };

    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .expect("read stdin");

    let mut mat = materialize::Materializer::new(std::path::Path::new(&root));
    let mut ingested = 0usize;
    for line in input.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let item = match materialize::parse_chunk(line) {
            Ok(item) => item,
            Err(e) => {
                eprintln!("aegis-mat: {}", e);
                exit(1);
            }
        };
        mat.ingest(item);
        ingested += 1;
    }

    let files = match mat.materialize() {
        Ok(files) => files,
        Err(e) => {
            eprintln!("aegis-mat: {}", e);
            exit(1);
        }
    };

    match sync {
        true => {
            if let Err(e) = mat.write_sync_manifest(&files) {
                eprintln!("aegis-mat: {}", e);
                exit(1);
            }
        }
        false => {}
    }

    println!("materialized {} item(s) into {} module file(s)", ingested, files.len());
    for f in &files {
        let label = f.module.clone().unwrap_or_else(|| "root".to_string());
        println!("  {}: {} ({} item(s))", label, f.path.display(), f.items);
    }
}