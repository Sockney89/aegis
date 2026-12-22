//! S1: the deterministic formatter.
//!
//! Contract:
//! - `compiler --fmt <file>` prints the canonical form of the parsed source.
//! - Round-trip is idempotent: formatting the formatted output changes nothing.
//! - For clean sample programs the formatted source still passes semantic
//!   analysis and codegen (no semantic drift).

use std::path::{Path, PathBuf};
use std::process::Command;

fn compiler_exe() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn run_fmt(file: &Path, out: &Path) -> bool {
    let status = Command::new(compiler_exe())
        .arg(file)
        .arg("--fmt")
        .stdout(std::fs::File::create(out).expect("create output"))
        .status()
        .expect("run compiler --fmt");
    status.success()
}

fn samples() -> Vec<(PathBuf, bool)> {
    let root = repo_root();
    vec![
        ("examples/demo.aegis", true),
        ("examples/hello.aegis", true),
        ("examples/fizzbuzz.aegis", true),
        ("examples/wordcount.aegis", true),
        ("examples/graph.aegis", true),
        ("examples/matchdemo.aegis", true),
        ("examples/constants.aegis", true),
        ("examples/optiondemo.aegis", true),
        ("examples/hof.aegis", true),
        ("examples/apps/wordfreq/lib.aegis", true),
        ("examples/apps/wordfreq/main.aegis", false),
        ("stdlib/mathstr.aegis", true),
        ("stdlib/stack.aegis", true),
        ("stdlib/set.aegis", true),
        ("stdlib/queue.aegis", true),
        ("stdlib/deque.aegis", true),
        ("stdlib/json.aegis", true),
        ("stdlib/csv.aegis", true),
        ("stdlib/table.aegis", true),
        ("tests/e2e/builtin_suite.aegis", true),
        ("tests/e2e/builtinbad.aegis", false),
        ("tests/e2e/mathstr_suite.aegis", false),
        ("tests/e2e/mathstrbad.aegis", false),
        ("tests/e2e/strutils_suite.aegis", true),
        ("tests/e2e/strutilsbad.aegis", false),
        ("tests/e2e/interp_suite.aegis", true),
        ("tests/e2e/interpbad.aegis", false),
        ("tests/e2e/stack_suite.aegis", false),
        ("tests/e2e/listpopbad.aegis", false),
        ("tests/e2e/set_suite.aegis", false),
        ("tests/e2e/queue_suite.aegis", false),
        ("tests/e2e/deque_suite.aegis", false),
        ("tests/e2e/csv_suite.aegis", false),
        ("tests/e2e/table_suite.aegis", false),
        ("tests/e2e/mapremovebad.aegis", false),
        ("tests/e2e/trait_suite.aegis", true),
        ("tests/e2e/traitbad.aegis", false),
        ("tests/e2e/pipeline_suite.aegis", false),
        ("tests/e2e/generic_suite.aegis", true),
        ("tests/e2e/genericbad.aegis", false),
        ("tests/e2e/generic_implbad.aegis", false),
        ("tests/e2e/generic_method_suite.aegis", true),
        ("tests/e2e/generic_methodbad.aegis", false),
        ("tests/e2e/generic_trait_suite.aegis", true),
        ("tests/e2e/generic_traitbad.aegis", false),
        ("tests/e2e/trait_bounds_suite.aegis", true),
        ("tests/e2e/trait_boundsbad.aegis", false),
        ("tests/e2e/actor_suite.aegis", true),
        ("tests/e2e/actor_id.aegis", true),
        ("tests/e2e/bad_actor_message.aegis", false),
        ("tests/e2e/test.aegis", true),
        ("tests/e2e/visibility.aegis", true),
        ("tests/e2e/visibilitybad.aegis", false),
        ("tests/e2e/visbad_field.aegis", false),
        ("tests/e2e/archive_suite.aegis", true),
        ("tests/e2e/loop.aegis", true),
        ("tests/e2e/loopbad.aegis", true),
        ("tests/e2e/rawstr_suite.aegis", true),
        ("tests/e2e/hofbad.aegis", false),
        ("compiler/testdata/broken/unhandled_result.aegis", false),
        ("compiler/testdata/broken/return_result_mismatch.aegis", false),
        ("compiler/testdata/broken/immutable_assign.aegis", false),
        ("compiler/testdata/broken/unknown_method.aegis", false),
        ("compiler/testdata/broken/emit_arity.aegis", false),
        ("examples/dungeon.aegis", false),
        ("examples/calc.aegis", true),
        ("tests/e2e/struct_arg_suite.aegis", true),
        ("tests/e2e/coll_suite.aegis", true),
        ("tests/e2e/collbad.aegis", false),
        ("tests/e2e/io_suite.aegis", true),
        ("tests/e2e/iobad.aegis", false),
        ("tests/e2e/listdir_suite.aegis", true),
        ("tests/e2e/listdirbad.aegis", false),
        ("tests/e2e/rand_suite.aegis", true),
        ("tests/e2e/randbad.aegis", false),
        ("tests/e2e/mathbad.aegis", false),
        ("tests/e2e/elif_suite.aegis", true),
        ("tests/e2e/multiline_lit_suite.aegis", true),
        ("tests/e2e/fmt_suite.aegis", true),
        ("tests/e2e/fmtbad.aegis", false),
        ("tests/e2e/power_suite.aegis", false),
        ("tests/e2e/main_result_suite.aegis", false),
        ("tests/e2e/pair_loop_suite.aegis", true),
        ("tests/e2e/enumerate_zip_suite.aegis", true),
        ("tests/e2e/capture_suite.aegis", true),
        ("tests/e2e/nested_closure_suite.aegis", true),
        ("tests/e2e/closure_extra_suite.aegis", true),
        ("tests/e2e/iterator_suite.aegis", true),
        ("tests/e2e/enum_suite.aegis", true),
        ("tests/e2e/json_suite.aegis", false),
        ("tests/e2e/sqlite_suite.aegis", true),
        ("tests/e2e/pattern_depth_suite.aegis", true),
        ("tests/e2e/nested_enum_suite.aegis", true),
        ("tests/e2e/stategate_suite.aegis", true),
        ("tests/e2e/width_suite.aegis", true),
        ("tests/e2e/bitwise_suite.aegis", true),
        ("tests/e2e/bitwise_bad.aegis", false),
        ("tests/e2e/extern_suite.aegis", true),
        ("tests/e2e/handle_suite.aegis", true),
        ("tests/e2e/out_suite.aegis", true),
        ("tests/e2e/cstr_suite.aegis", true),
        ("tests/e2e/cb_suite.aegis", true),
        ("tests/e2e/export_lib.aegis", true),
        ("tests/e2e/exportbad.aegis", false),
        ("tests/e2e/handlebad.aegis", false),
        ("tests/e2e/outbad.aegis", false),
        ("tests/e2e/struct_abi.aegis", true),
        ("tests/e2e/structbad.aegis", false),
        ("tests/e2e/structbad2.aegis", false),
        ("tests/e2e/structbad3.aegis", false),
        ("tests/e2e/structbad4.aegis", false),
        ("tests/e2e/region_suite.aegis", true),
        ("tests/e2e/regionbad.aegis", false),
        ("tests/e2e/match_expr_suite.aegis", true),
        ("tests/e2e/match_exprbad.aegis", false),
        ("tests/e2e/block_expr_suite.aegis", true),
        ("tests/e2e/blockexprbad.aegis", false),
        ("tests/e2e/regex_suite.aegis", false),
        ("tests/e2e/file_io_suite.aegis", false),
        ("tests/e2e/watch_suite.aegis", false),
        ("tests/e2e/cli_framework_suite.aegis", false),
        ("tests/e2e/pbt_suite.aegis", false),
        ("tests/e2e/log_suite.aegis", false),
        ("tests/e2e/derive_suite.aegis", false),
        ("tests/e2e/derivebad.aegis", false),
        ("tests/e2e/unix_socket_suite.aegis", false),
        ("tests/e2e/crypto_suite.aegis", false),
        ("tests/e2e/arc_temp_suite.aegis", true),
    ]
    .into_iter()
    .map(|(rel, clean)| (root.join(rel), clean))
    .collect()
}

#[test]
fn format_is_idempotent_across_all_samples() {
    let tmp = std::env::temp_dir();
    let pass1 = tmp.join("s1_pass1.aegis");
    let pass2 = tmp.join("s1_pass2.aegis");

    for (file, _) in samples() {
        let label = file.to_string_lossy().to_string();
        assert!(
            run_fmt(&file, &pass1),
            "first format should succeed: {}",
            label
        );
        let first = std::fs::read_to_string(&pass1).unwrap_or_default();
        assert!(run_fmt(&pass1, &pass2), "reparse+format should succeed: {}", label);
        let second = std::fs::read_to_string(&pass2).unwrap_or_default();
        assert_eq!(first, second, "format(format(x)) must equal format(x): {}", label);
    }
}

#[test]
fn format_output_is_stable_text() {
    // Determinism: two runs over the same input produce byte-identical output.
    let (file, _) = samples().into_iter().next().unwrap();
    let tmp = std::env::temp_dir();
    let a = tmp.join("s1_stable_a.aegis");
    let b = tmp.join("s1_stable_b.aegis");
    assert!(run_fmt(&file, &a));
    assert!(run_fmt(&file, &b));
    assert_eq!(
        std::fs::read_to_string(&a).unwrap(),
        std::fs::read_to_string(&b).unwrap()
    );
}

#[test]
fn formatted_clean_samples_still_compile() {
    let tmp = std::env::temp_dir();
    let formatted = tmp.join("s1_fmt.aegis");
    let obj = tmp.join("s1_fmt.o");

    for (file, clean) in samples() {
        if !clean {
            continue;
        }
        let label = file.to_string_lossy().to_string();
        assert!(run_fmt(&file, &formatted), "fmt failed: {}", label);

        // Formatted output must pass semantic analysis + codegen end to end.
        let out = Command::new(compiler_exe())
            .arg(&formatted)
            .arg("--json")
            .arg("--emit-obj")
            .arg(&obj)
            .output()
            .expect("run compiler on formatted source");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("\"ok\": true"),
            "formatted source must still compile cleanly: {} (status={})",
            label,
            out.status
        );
        let _ = std::fs::remove_file(&obj);
    }
}