use std::process::Command;

#[test]
fn version_sync_gate_passes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let status = if cfg!(target_os = "windows") {
        let script = root.join("tools").join("check-version-sync.ps1");
        Command::new("powershell")
            .arg("-File")
            .arg(&script)
            .current_dir(root)
            .status()
            .expect("run check-version-sync.ps1")
    } else {
        // On Linux, check-version-sync.ps1 isn't available; skip (version sync
        // is enforced by the shell gate).
        return;
    };
    assert!(status.success(), "version sync gate failed");
}