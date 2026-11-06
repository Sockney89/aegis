use std::process::Command;

#[test]
fn docs_sync_gate_passes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let script = root.join("tools").join("check-docs-sync.ps1");
    let status = Command::new("powershell")
        .arg("-File")
        .arg(&script)
        .current_dir(root)
        .status()
        .expect("run check-docs-sync.ps1");
    assert!(status.success(), "docs sync gate failed");
}