//! Phase 4: the agentic fix loop.
//!
//! - Every intentionally-broken fixture must produce the expected JSON
//!   diagnostics from the compiler (this is the "suite of intentionally-broken
//!   programs with expected JSON diagnostics" contract).
//! - The repair engine must converge (to a clean compile) on the reparable
//!   fixtures and must halt cleanly with remaining diagnostics on the
//!   unreparable ones (no infinite loop, no modification of the fixture file).

#[path = "../src/repair.rs"]
mod repair;

use std::path::{Path, PathBuf};
use std::process::Command;

fn compiler_exe() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join("broken")
        .join(format!("{}.aegis", name))
}

fn compile_json(name: &str) -> (bool, repair::Report) {
    let file = fixture(name);
    let obj = std::env::temp_dir().join(format!("p4_probe_{}.o", name));
    let out = Command::new(compiler_exe())
        .arg(&file)
        .arg("--json")
        .arg("--emit-obj")
        .arg(&obj)
        .output()
        .expect("run compiler");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let _ = std::fs::remove_file(&obj);
    let report = repair::parse_report(&text).expect("compiler output must be valid JSON");
    (out.status.success(), report)
}

#[test]
fn broken_fixtures_report_expected_json_diagnostics() {
    let expects: &[(&str, &str)] = &[
        ("unhandled_result", "result"),
        ("return_result_mismatch", "type"),
        ("immutable_assign", "mutability"),
        ("unknown_method", "name"),
        ("emit_arity", "event"),
    ];
    for (name, code) in expects {
        let (ok, report) = compile_json(name);
        assert!(!ok, "fixture '{}' must fail to compile", name);
        assert_eq!(report.phase, "semantic", "fixture '{}'", name);
        assert!(
            report.diagnostics.iter().any(|d| d.code == *code),
            "fixture '{}': expected code '{}', got {:?}",
            name,
            code,
            report.diagnostics
        );
        for d in &report.diagnostics {
            assert!(d.line > 0, "fixture '{}': diagnostic must have a line", name);
        }
    }
}

#[test]
fn repair_loop_converges_on_reparable_fixtures() {
    let cases: &[(&str, &str)] = &[
        ("unhandled_result", "match self.make()"),
        ("return_result_mismatch", "return ok(5)"),
        ("immutable_assign", "let mut total"),
    ];
    for (name, expected_source) in cases {
        let file = fixture(name);
        let original = std::fs::read_to_string(&file).unwrap();
        let result = repair::run_fix_loop(Path::new(compiler_exe()), &file, 10)
            .unwrap_or_else(|e| panic!("{}: loop failed: {}", name, e));
        assert!(result.fixed, "{}: expected fix, phase={}, remaining={:?}", name, result.final_phase, result.remaining);
        assert_eq!(result.final_phase, "done", "{}: final compile must pass", name);
        assert!(result.rounds >= 1, "{}: expected at least one repair", name);
        assert!(
            result.final_source.contains(expected_source),
            "{}: expected '{}' in repaired source, got:\n{}",
            name,
            expected_source,
            result.final_source
        );
        // the fixture itself must be untouched
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            original,
            "{}: fixture file was modified by the loop",
            name
        );
    }
}

#[test]
fn repair_loop_stops_on_unreparable_fixtures() {
    for name in ["unknown_method", "emit_arity"] {
        let file = fixture(name);
        let result = repair::run_fix_loop(Path::new(compiler_exe()), &file, 10)
            .unwrap_or_else(|e| panic!("{}: loop failed: {}", name, e));
        assert!(
            !result.fixed,
            "{}: expected the loop to stop unrepaired (phase={})",
            name,
            result.final_phase
        );
        assert!(
            !result.remaining.is_empty(),
            "{}: unrepaired result must keep its diagnostics",
            name
        );
    }
}