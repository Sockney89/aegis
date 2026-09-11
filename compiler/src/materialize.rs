//! S4: materialization — group a JSON-lines wire stream of top-level items by
//! their current `@module` tag (untagged items belong to the root module) and
//! write canonical source files: `src/<module>.ag`, `src/root.ag`.
//!
//! The module scope is a running value: an `@module <name>` tag switches the
//! current module until the next tag, mirroring the parser's own module scope.

use crate::ast::{Item, ModuleTag, Program};
use crate::fmt::format_program;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ModuleFile {
    pub module: Option<String>,
    pub path: PathBuf,
    pub items: usize,
}

pub struct Materializer {
    root: PathBuf,
    current: Option<String>,
    groups: BTreeMap<Option<String>, Vec<Item>>,
}

impl Materializer {
    pub fn new(root: &Path) -> Self {
        Materializer {
            root: root.to_path_buf(),
            current: None,
            groups: BTreeMap::new(),
        }
    }

    /// Routes one item into the active module group, updating the current
    /// module when the item is an `@module` tag.
    pub fn ingest(&mut self, item: Item) {
        if let Item::ModuleTag(ref m) = item {
            self.current = Some(m.name.clone());
        }
        self.groups.entry(self.current.clone()).or_default().push(item);
    }

    /// Number of distinct module groups accumulated so far.
    #[allow(dead_code)]
    pub fn module_count(&self) -> usize {
        self.groups.len()
    }

    /// Writes `src/<module>.ag` (and `src/root.ag` for untagged items), each
    /// containing the canonical form of its items. Returns the files written.
    pub fn materialize(&mut self) -> Result<Vec<ModuleFile>, String> {
        let src = self.root.join("src");
        fs::create_dir_all(&src)
            .map_err(|e| format!("materialize: cannot create {}: {}", src.display(), e))?;

        let modules: BTreeMap<Option<String>, Vec<Item>> = std::mem::take(&mut self.groups);
        let mut files = Vec::new();

        for (module, items) in modules.into_iter() {
            // Ensure the module file begins with exactly one `@module` header:
            // the stream may or may not have carried its own tag.
            let has_header = matches!(
                items.first(),
                Some(Item::ModuleTag(t)) if Some(t.name.as_str()) == module.as_deref()
            );

            let mut program_items = Vec::with_capacity(items.len() + 1);
            if has_header {
                program_items.extend(items);
            } else {
                if let Some(name) = &module {
                    program_items.push(Item::ModuleTag(ModuleTag {
                        name: name.clone(),
                        line: 1,
                        col: 1,
                    }));
                }
                program_items.extend(items);
            }

            let count = program_items.len();
            let text = format_program(&Program { items: program_items });

            let path = match &module {
                Some(name) => src.join(format!("{}.ag", name)),
                None => src.join("root.ag"),
            };
            fs::write(&path, text)
                .map_err(|e| format!("materialize: cannot write {}: {}", path.display(), e))?;
            files.push(ModuleFile { module, path, items: count });
        }

        Ok(files)
    }

    /// End-of-source: materialize and write all accumulated module files.
    /// Returns the files written (empty if nothing was ingested).
    pub fn eos(&mut self) -> Result<Vec<ModuleFile>, String> {
        self.materialize()
    }

    /// Explicit SYNC snapshot: durably records the set of module files that the
    /// current materialization produced (the "latest known-good view").
    pub fn write_sync_manifest(&self, files: &[ModuleFile]) -> Result<(), String> {
        let aegis = self.root.join(".aegis");
        fs::create_dir_all(&aegis)
            .map_err(|e| format!("materialize: cannot create {}: {}", aegis.display(), e))?;

        let modules: Vec<serde_json::Value> = files
            .iter()
            .map(|f| {
                let rel = f
                    .path
                    .strip_prefix(&self.root)
                    .unwrap_or(&f.path)
                    .to_string_lossy()
                    .replace('\\', "/");
                serde_json::json!({
                    "module": f.module,
                    "file": rel,
                    "items": f.items,
                })
            })
            .collect();
        let manifest = serde_json::json!({
            "schema": 1,
            "kind": "sync",
            "modules": modules,
            "generated": now_unix(),
        });
        let text = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("materialize: manifest encode: {}", e))?;

        let tmp = aegis.join("sync.json.tmp");
        let final_path = aegis.join("sync.json");
        fs::write(&tmp, text)
            .map_err(|e| format!("materialize: cannot write {}: {}", tmp.display(), e))?;
        fs::rename(&tmp, &final_path)
            .map_err(|e| format!("materialize: cannot commit {}: {}", final_path.display(), e))?;
        Ok(())
    }
}

/// Parses one JSON-lines chunk (`{"schema":N,"item":{...}}` or the end-of-
/// source marker `{"schema":N,"item":null}`). Returns `None` for EoS.
pub fn parse_stream_chunk(line: &str) -> Result<Option<Item>, String> {
    #[derive(Deserialize)]
    struct Chunk {
        #[serde(rename = "schema")]
        _schema: u32,
        item: Option<Item>,
    }
    let chunk: Chunk =
        serde_json::from_str(line).map_err(|e| format!("materialize: chunk: {}", e))?;
    Ok(chunk.item)
}

/// Parses a chunk that is expected to carry an item (errors on EoS).
#[allow(dead_code)]
pub fn parse_chunk(line: &str) -> Result<Item, String> {
    parse_stream_chunk(line)?
        .ok_or_else(|| "materialize: expected an item chunk, got end-of-source".into())
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}