//! S3: JSON AST wire schema, exercised through the real `compiler --ast-json`
//! CLI: every top-level item becomes one schema-versioned chunk, and decoding
//! + re-encoding a chunk is the identity on the wire.

#[path = "../src/wire.rs"]
mod wire;

#[path = "../src/ast.rs"]
mod ast;

use std::path::{Path, PathBuf};
use std::process::Command;

fn compiler_exe() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn chunks_of_fixture(name: &str) -> Vec<String> {
    let file = repo_root().join(name);
    let out = Command::new(compiler_exe())
        .arg(&file)
        .arg("--ast-json")
        .output()
        .expect("run compiler --ast-json");
    assert!(out.status.success(), "--ast-json should exit 0");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

#[test]
fn one_schema_chunk_per_top_level_item() {
    for name in ["examples/demo.aegis", "tests/e2e/test.aegis"] {
        let chunks = chunks_of_fixture(name);
        assert!(!chunks.is_empty(), "{} must produce chunks", name);
        for c in &chunks {
            let (schema, Some(_item)) = wire::decode(c).expect("decode chunk") else {
                panic!("item chunk must not decode as EoS: {}", c);
            };
            assert_eq!(schema, wire::SCHEMA_VERSION, "schema version field: {}", c);
        }
    }
}

#[test]
fn decode_reencode_is_identity_on_the_wire() {
    for name in ["examples/demo.aegis", "tests/e2e/test.aegis"] {
        for c in chunks_of_fixture(name) {
            let (_schema, Some(item)) = wire::decode(&c).expect("decode chunk") else {
                panic!("item chunk must not decode as EoS: {}", c);
            };
            let re = wire::encode(&item).expect("re-encode chunk");
            assert_eq!(c, re, "decode(encode(x)) == x on the wire for {}: {}", name, c);
        }
    }
}