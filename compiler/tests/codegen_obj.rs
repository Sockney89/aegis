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