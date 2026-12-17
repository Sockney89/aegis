use std::path::{Path, PathBuf};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn aegis_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            aegis_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("aegis") {
            out.push(path);
        }
    }
}

#[test]
fn runtime_abi_version_matches_prebuilt_metadata() {
    let runtime = read(&root().join("compiler/runtime/runtime.c"));
    let marker = "AEGIS_RUNTIME_ABI_VERSION";
    let line = runtime
        .lines()
        .find(|l| l.contains("#define") && l.contains(marker))
        .expect("AEGIS_RUNTIME_ABI_VERSION define missing from runtime.c");
    let source_version: i64 = line
        .split_whitespace()
        .last()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("cannot parse ABI version from: {line}"));

    let prebuilt = root().join("compiler/runtime/prebuilt");
    let mut checked = 0;
    for entry in std::fs::read_dir(&prebuilt).expect("read prebuilt dir") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let meta: serde_json::Value = serde_json::from_str(&read(&path)).expect("parse metadata");
        let v = meta
            .get("abi_version")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| panic!("{}: abi_version missing", path.display()));
        assert_eq!(
            v, source_version,
            "{} says ABI {v} but runtime.c defines {source_version}",
            path.display()
        );
        checked += 1;
    }
    assert!(checked > 0, "no prebuilt runtime metadata found");
    assert!(
        runtime.contains("aegis_runtime_abi_version"),
        "runtime.c must export aegis_runtime_abi_version"
    );
}

#[test]
fn every_stdlib_runtime_extern_is_defined() {
    let runtime = read(&root().join("compiler/runtime/runtime.c"));
    let mut files = Vec::new();
    aegis_files(&root().join("stdlib"), &mut files);
    assert!(!files.is_empty(), "no stdlib sources found");

    let mut missing = Vec::new();
    for file in &files {
        let text = read(file);
        for line in text.lines() {
            let Some(pos) = line.find("extern \"C\" fn ") else { continue };
            let rest = &line[pos + "extern \"C\" fn ".len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.starts_with("aegis_") {
                continue;
            }
            if !runtime.contains(&name) {
                missing.push(format!("{}: {name}", file.display()));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "stdlib declares runtime externs that runtime.c does not define:\n{}",
        missing.join("\n")
    );
}
