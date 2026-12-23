//! S4: materialization.
//!
//! - untagged items land in `src/root.ag`,
//! - items following an `@module <name>` tag land in `src/<name>.ag`,
//! - a module tag mid-stream switches the current group,
//! - produced `.ag` files reparse through the real compiler (`--fmt` is clean),
//! - `--sync` writes an explicit snapshot manifest.

#[path = "../src/ast.rs"]
mod ast;

#[path = "../src/fmt.rs"]
mod fmt;

#[path = "../src/materialize.rs"]
mod materialize;

use std::path::PathBuf;
use std::process::Command;

fn tmp_ws(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("mat_test_{}", tag));
    let _ = std::fs::remove_dir_all(&p);
    p
}

fn struct_item(name: &str) -> ast::Item {
    ast::Item::Struct(ast::StructDef {
        name: name.to_string(),
        ty_params: vec![],
        fields: vec![ast::Field {
            name: "x".to_string(),
            ty: ast::Type::Named("Int".to_string()),
            mutable: false,
            visibility: ast::Visibility::Private,
        }],
        line: 1,
        col: 1,
        visibility: ast::Visibility::Private,
        is_actor: false,
        repr_c: false,
        derives: vec![],
    })
}

fn tag_item(name: &str) -> ast::Item {
    ast::Item::ModuleTag(ast::ModuleTag {
        name: name.to_string(),
        line: 1,
        col: 1,
    })
}

fn chunk(item: &ast::Item) -> String {
    format!(
        "{{\"schema\":3,\"item\":{}}}",
        serde_json::to_string(item).expect("serialize item")
    )
}

fn compiler_exe() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn feed(mat: &mut materialize::Materializer, items: &[ast::Item]) {
    for it in items {
        let parsed = materialize::parse_chunk(&chunk(it)).expect("parse chunk");
        mat.ingest(parsed);
    }
}

#[test]
fn eos_marker_gates_materialization() {
    let root = tmp_ws("eos_gate");
    let mut mat = materialize::Materializer::new(&root);

    // an EoS chunk decodes to no item (end-of-source marker)
    let mut chunks = vec![chunk(&struct_item("Standalone"))];
    chunks.push("{\"schema\":3,\"item\":null}".to_string());
    let mut parsed_items = 0;
    for c in &chunks {
        match materialize::parse_stream_chunk(c).expect("parse stream chunk") {
            None => {}
            Some(item) => {
                mat.ingest(item);
                parsed_items += 1;
            }
        }
    }
    assert_eq!(parsed_items, 1);

    // gating: nothing is written until EoS is raised
    assert!(!root.join("src").join("root.ag").exists(), "must stay SUSPENDED before EoS");

    let files = mat.eos().expect("materialize on EoS");
    assert_eq!(files.len(), 1);
    assert!(root.join("src").join("root.ag").exists(), "EoS must materialize the buffered items");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn untagged_items_land_in_root_until_first_tag() {
    let root = tmp_ws("root_file");
    let mut mat = materialize::Materializer::new(&root);
    feed(&mut mat, &[
        struct_item("Standalone"),
        tag_item("bank"),
        struct_item("BankAccount"),
    ]);
    let files = mat.materialize().expect("materialize");

    assert_eq!(files.len(), 2, "root + bank");
    assert_eq!(files[0].module, None);
    assert_eq!(files[0].path, root.join("src").join("root.ag"));
    assert_eq!(files[0].items, 1);
    assert_eq!(files[1].module.as_deref(), Some("bank"));
    assert_eq!(files[1].path, root.join("src").join("bank.ag"));
    assert_eq!(files[1].items, 2);

    let root_text = std::fs::read_to_string(&files[0].path).expect("root.ag");
    assert!(!root_text.contains("module "), "root.ag must not carry a tag: {}", root_text);

    let bank_text = std::fs::read_to_string(&files[1].path).expect("bank.ag");
    assert!(bank_text.starts_with("@module bank"), "{}", bank_text);
    assert_eq!(bank_text.matches("@module").count(), 1, "single header: {}", bank_text);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn module_tag_mid_stream_switches_groups() {
    let root = tmp_ws("switching");
    let mut mat = materialize::Materializer::new(&root);
    feed(&mut mat, &[
        tag_item("orders"),
        struct_item("Order"),
        tag_item("billing"),
        struct_item("Invoice"),
        struct_item("LineItem"),
    ]);
    let files = mat.materialize().expect("materialize");

    let orders = files.iter().find(|f| f.module.as_deref() == Some("orders")).expect("orders file");
    let billing = files.iter().find(|f| f.module.as_deref() == Some("billing")).expect("billing file");
    assert_eq!(orders.items, 2, "Order + @module header");
    assert_eq!(billing.items, 3, "Invoice + LineItem + header");

    let billing_text = std::fs::read_to_string(&billing.path).expect("billing.ag");
    assert!(billing_text.contains("struct Invoice"));
    assert!(billing_text.contains("struct LineItem"));
    assert!(!billing_text.contains("struct Order"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn materialized_files_reparse_through_the_real_compiler() {
    let root = tmp_ws("reparse");
    let mut mat = materialize::Materializer::new(&root);
    feed(&mut mat, &[
        struct_item("Standalone"),
        tag_item("bank"),
        struct_item("BankAccount"),
    ]);
    let files = mat.materialize().expect("materialize");

    for f in &files {
        let status = Command::new(compiler_exe())
            .arg(&f.path)
            .arg("--fmt")
            .stdout(std::process::Stdio::piped())
            .status()
            .expect("compiler --fmt");
        assert!(status.success(), "materialized file must reparse: {}", f.path.display());
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sync_snapshot_records_the_module_files() {
    let root = tmp_ws("sync");
    let mut mat = materialize::Materializer::new(&root);
    feed(&mut mat, &[tag_item("bank"), struct_item("BankAccount")]);
    let files = mat.materialize().expect("materialize");
    mat.write_sync_manifest(&files).expect("sync manifest");

    let manifest_path = root.join(".aegis").join("sync.json");
    let text = std::fs::read_to_string(&manifest_path).expect("read sync.json");
    let v: serde_json::Value = serde_json::from_str(&text).expect("valid manifest JSON");
    assert_eq!(v["kind"], "sync");
    let modules = v["modules"].as_array().expect("modules array");
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0]["module"], "bank");
    assert_eq!(modules[0]["file"], "src/bank.ag");
    let _ = std::fs::remove_dir_all(&root);
}