use std::path::{Path, PathBuf};
use std::process::Output;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let mut dir = std::env::temp_dir();
    dir.push(format!("aegis-cli-test-{}-{}-{}", tag, std::process::id(), nanos));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn aegis(dir: &Path, args: &[&str]) -> Output {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_aegis"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run aegis");
    assert!(
        out.status.success(),
        "aegis {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn read_json(path: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(path).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn init_opencode_writes_local_mcp_entry() {
    let dir = temp_dir("opencode");
    aegis(&dir, &["init", "--tool", "opencode", "--cc", r"C:\LLVM\bin\clang.exe"]);

    let cfg = read_json(&dir.join("opencode.json"));
    assert_eq!(cfg["$schema"], "https://opencode.ai/config.json");
    let entry = &cfg["mcp"]["aegis"];
    assert_eq!(entry["type"], "local");
    assert_eq!(entry["enabled"], true);
    let cmd = entry["command"].as_array().expect("command array");
    assert_eq!(cmd.len(), 1);
    assert!(cmd[0].as_str().unwrap().contains("aegis-mcp"));
    assert_eq!(entry["environment"]["AEGIS_CC"], "C:/LLVM/bin/clang.exe");
}

#[test]
fn init_claude_merges_existing_servers() {
    let dir = temp_dir("claude");
    let path = dir.join(".mcp.json");
    std::fs::write(
        &path,
        r#"{ "mcpServers": { "other": { "command": "other-server" } } }"#,
    )
    .unwrap();

    aegis(&dir, &["init", "--tool", "claude", "--cc", "/usr/bin/clang"]);

    let cfg = read_json(&path);
    assert_eq!(cfg["mcpServers"]["other"]["command"], "other-server");
    let entry = &cfg["mcpServers"]["aegis"];
    assert!(entry["command"].as_str().unwrap().contains("aegis-mcp"));
    assert_eq!(entry["env"]["AEGIS_CC"], "/usr/bin/clang");
    assert_eq!(entry["args"].as_array().unwrap().len(), 0);
}

#[test]
fn init_cursor_and_windsurf_use_mcpservers() {
    for (tool, rel) in [("cursor", ".cursor/mcp.json"), ("windsurf", "mcp_config.json")] {
        let dir = temp_dir(tool);
        aegis(&dir, &["init", "--tool", tool, "--cc", "/usr/bin/clang"]);
        let cfg = read_json(&dir.join(rel));
        assert!(
            cfg["mcpServers"]["aegis"]["command"]
                .as_str()
                .unwrap()
                .contains("aegis-mcp"),
            "{} entry missing",
            tool
        );
    }
}

#[test]
fn init_vscode_uses_servers_and_stdio() {
    let dir = temp_dir("vscode");
    aegis(&dir, &["init", "--tool", "vscode", "--cc", "/usr/bin/clang"]);
    let cfg = read_json(&dir.join(".vscode/mcp.json"));
    let entry = &cfg["servers"]["aegis"];
    assert_eq!(entry["type"], "stdio");
    assert!(entry["command"].as_str().unwrap().contains("aegis-mcp"));
}

#[test]
fn init_codex_writes_toml_table() {
    let dir = temp_dir("codex");
    aegis(&dir, &["init", "--tool", "codex", "--cc", "/usr/bin/clang"]);
    let text = std::fs::read_to_string(dir.join(".codex/config.toml")).unwrap();
    assert!(text.contains("[mcp_servers.aegis]"), "{}", text);
    assert!(text.contains("command = \""));
    assert!(text.contains("aegis-mcp"));
    assert!(text.contains("env = { AEGIS_CC = \"/usr/bin/clang\" }"), "{}", text);
}

#[test]
fn init_codex_replaces_prior_aegis_table() {
    let dir = temp_dir("codex-merge");
    let path = dir.join(".codex/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "model = \"gpt\"\n\n[mcp_servers.aegis]\ncommand = \"stale\"\n\n[other]\nkey = 1\n",
    )
    .unwrap();

    aegis(&dir, &["init", "--tool", "codex", "--cc", "/usr/bin/clang"]);

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("model = \"gpt\""), "{}", text);
    assert!(text.contains("[other]"), "{}", text);
    assert!(!text.contains("stale"), "{}", text);
    assert_eq!(text.matches("[mcp_servers.aegis]").count(), 1, "{}", text);
}

#[test]
fn init_all_writes_every_client() {
    let dir = temp_dir("all");
    aegis(&dir, &["init", "--tool", "all", "--cc", "/usr/bin/clang"]);
    for rel in [
        "opencode.json",
        ".mcp.json",
        ".cursor/mcp.json",
        ".vscode/mcp.json",
        "mcp_config.json",
        ".codex/config.toml",
    ] {
        assert!(dir.join(rel).exists(), "missing {}", rel);
    }
}

#[test]
fn init_is_idempotent() {
    let dir = temp_dir("idem");
    aegis(&dir, &["init", "--tool", "opencode", "--cc", "/usr/bin/clang"]);
    let first = std::fs::read_to_string(dir.join("opencode.json")).unwrap();
    aegis(&dir, &["init", "--tool", "opencode", "--cc", "/usr/bin/clang"]);
    let second = std::fs::read_to_string(dir.join("opencode.json")).unwrap();
    assert_eq!(first, second);
}
