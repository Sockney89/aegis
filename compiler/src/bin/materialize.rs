//! aegis-mat: S4 materializer with S5 EoS gating.
//!
//! Reads a JSON-lines wire stream (`compiler --ast-json` chunks) from stdin and
//! materializes it into the workspace: `src/<module>.ag`, untagged -> `src/root.ag`.
//! Materialization is gated on an explicit EoS marker chunk (`{"schema":N,"item":null}`);
//! without one, EOF is treated as an implicit end-of-source.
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
    let mut eos_seen = false;
    for line in input.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match materialize::parse_stream_chunk(line) {
            Ok(None) => { eos_seen = true; }
            Ok(Some(item)) => { mat.ingest(item); ingested += 1; }
            Err(e) => {
                eprintln!("aegis-mat: {}", e);
                exit(1);
            }
        }
    }

    if !eos_seen {
        eprintln!("aegis-mat: stream ended without explicit EoS marker (treating EOF as end-of-source)");
    }

    let files = match mat.eos() {
        Ok(files) => files,
        Err(e) => {
            eprintln!("aegis-mat: {}", e);
            exit(1);
        }
    };

    if sync {
        if let Err(e) = mat.write_sync_manifest(&files) {
            eprintln!("aegis-mat: {}", e);
            exit(1);
        }
    }

    println!("materialized {} item(s) into {} module file(s)", ingested, files.len());
    for f in &files {
        let label = f.module.clone().unwrap_or_else(|| "root".to_string());
        println!("  {}: {} ({} item(s))", label, f.path.display(), f.items);
    }
}
