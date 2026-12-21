use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn collect_aegis(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_aegis(&path, out);
        } else if path.extension().and_then(|x| x.to_str()) == Some("aegis") {
            out.push(path);
        }
    }
}

fn ignored_functions(root: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    let path = root.join("tools").join("stdlib-docs-ignore.txt");
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            set.insert(t.to_string());
        }
    }
    set
}

#[test]
fn every_stdlib_function_is_commented_or_ignored() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let ignored = ignored_functions(&root);
    let mut files = Vec::new();
    collect_aegis(&root.join("stdlib"), &mut files);
    files.sort();

    let mut missing = Vec::new();
    for path in files {
        let module = path.file_name().unwrap().to_string_lossy().to_string();
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {}", path.display(), e));
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            if t.starts_with("extern ") || !t.starts_with("fn ") {
                continue;
            }
            let name: String = t[3..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                continue;
            }
            let mut documented = false;
            let mut j = i;
            while j > 0 {
                j -= 1;
                let prev = lines[j].trim_start();
                if prev.starts_with("//") {
                    documented = true;
                    break;
                }
                if prev.starts_with("requires ") || prev.starts_with("ensures ") || prev.starts_with('@') {
                    continue;
                }
                break;
            }
            if documented {
                continue;
            }
            if ignored.contains(&format!("{}: {}", module, name)) {
                continue;
            }
            missing.push(format!("{}:{}: {}", module, i + 1, name));
        }
    }

    assert!(
        missing.is_empty(),
        "stdlib functions without a hover comment (add one, or list them in \
         tools/stdlib-docs-ignore.txt as intentional internals):\n{}",
        missing.join("\n")
    );
}
