use std::path::PathBuf;
use std::process::Command;

fn temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("aegis-update-test-{}-{}", std::process::id(), nanos));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn update_dry_run_reads_local_release_metadata() {
    let dir = temp_dir();
    std::fs::write(
        dir.join("release.json"),
        r#"{"version":"0.6.0","target":"x86_64-pc-windows-msvc"}"#,
    )
    .unwrap();
    let base = format!("file:///{}", dir.to_string_lossy().replace('\\', "/"));
    let output = Command::new(env!("CARGO_BIN_EXE_aegis"))
        .args(["update", "--dry-run", "--force", "--base-url", &base])
        .output()
        .expect("run aegis update");
    assert!(output.status.success(), "update failed: {}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = format!("{} -> 0.6.0", env!("CARGO_PKG_VERSION"));
    assert!(stdout.contains(&expected), "unexpected output: {}", stdout);
    let _ = std::fs::remove_dir_all(dir);
}
