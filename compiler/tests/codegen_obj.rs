use std::path::PathBuf;
use std::process::Command;

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "aegis-codegen-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn codegen_emits_demo_object_and_ir() {
    let demo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("examples")
        .join("demo.aegis");
    let out = temp_dir().join("demo.o");

    let ir = Command::new(compiler())
        .arg(&demo)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);

    // target triple fixed for a well-defined ABI
    assert!(text.contains("target triple = \"x86_64-pc-windows-msvc\""));
    // methods + event + runtime hook are all present
    assert!(text.contains("aegis_BankAccount_deposit"));
    assert!(text.contains("aegis_Order_process_payment"));
    assert!(text.contains("aegis_event_OrderPaid"));
    // contracts lower to the runtime hook
    assert!(text.contains("aegis_assert_fail"));
    // ensures must snapshot old(self.balance)
    assert!(text.contains("old"));

    let bytes = std::fs::read(&out).expect("read object");
    assert!(bytes.len() > 100, "object unexpectedly small");
    // COFF x86-64 machine id is the first field of the file header
    assert_eq!(&bytes[0..2], &[0x64, 0x86], "not an x86-64 COFF object");
}

#[test]
fn codegen_emits_list_abi_as_two_scalar_params() {
    let src = "struct S { x: Int }\nimpl S {\n  fn total(mut self, xs: List[Int]) -> Int { return xs.length() }\n}\n";
    let dir = temp_dir();
    let file = dir.join("listabi.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("listabi.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);

    // A List[T] crosses the C ABI as {i64 len, ptr handle}, NOT a by-value
    // { i64, ptr } aggregate (win64 passes >8-byte aggregates by reference).
    assert!(
        text.contains("define i64 @aegis_S_total(ptr %0, i64 %1, ptr %2)"),
        "expected split list ABI, got:\n{}",
        text
    );
    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &[0x64, 0x86], "not an x86-64 COFF object");
}

#[test]
fn codegen_emits_arc_retain_and_release() {
    let src = "struct S { x: Int }\nimpl S {\n  fn pair(mut self) -> Int {\n    let mut a = [1, 2, 3]\n    let b = a\n    a = b\n    return a[0]\n  }\n}\n";
    let dir = temp_dir();
    let file = dir.join("arc.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("arc.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);
    let fn_text = &text[text.find("aegis_S_pair").unwrap()..];

    // literal init owns (rc=1); `let b = a` retains; `a = b` retains the new
    // handle and releases the old one; exit releases both locals exactly once.
    assert!(fn_text.contains("call void @aegis_list_retain"), "missing retain: {fn_text}");
    assert!(fn_text.contains("call void @aegis_list_release"), "missing release: {fn_text}");

    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &[0x64, 0x86], "not an x86-64 COFF object");
}

#[test]
fn codegen_rejects_unknown_struct_type() {
    let src = "struct Foo { x: Int }\nimpl Foo {\n  fn f() -> MissingType { return 0 }\n}\n";
    let dir = temp_dir();
    let file = dir.join("bad.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("bad.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    // unknown types are caught in semantic analysis, not codegen
    assert!(!ir.status.success());
    let err = String::from_utf8_lossy(&ir.stderr);
    assert!(err.to_lowercase().contains("missingtype"), "got: {}", err);
}

#[test]
fn codegen_compiles_map_operations() {
    let src = "struct M { scores: Map[String, Int] }\nimpl M {\n  fn probe(mut self) -> Int {\n    let mut m = {\"a\": 10, \"b\": 20}\n    m.insert(\"c\", 30)\n    let hit = m.contains(\"b\")\n    if hit && m.length() == 3 {\n      return m[\"c\"] + m[\"a\"]\n    }\n    return 99\n  }\n}\n";
    let dir = temp_dir();
    let file = dir.join("maps.aegis");
    std::fs::write(&file, src).unwrap();
    let out = dir.join("maps.o");
    let ir = Command::new(compiler())
        .arg(&file)
        .arg("--ir")
        .arg("--emit-obj")
        .arg(&out)
        .output()
        .expect("run compiler");
    assert!(
        ir.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let text = String::from_utf8_lossy(&ir.stdout);
    // literal alloc + inserts + contains + length + index reads
    assert!(text.contains("call ptr @aegis_map_alloc(i64 2)"));
    assert!(text.contains("@aegis_map_set"));
    assert!(text.contains("@aegis_map_contains"));
    assert!(text.contains("@aegis_map_len"));
    assert!(text.contains("@aegis_map_get"));
    // owned map literal must be released at exit (one per return path)
    let fn_text = &text[text.find("aegis_M_probe").unwrap()..];
    let releases = fn_text.matches("call void @aegis_map_release").count();
    assert!(releases >= 1, "expected a map release: {fn_text}");

    let bytes = std::fs::read(&out).expect("read object");
    assert_eq!(&bytes[0..2], &[0x64, 0x86], "not an x86-64 COFF object");
}