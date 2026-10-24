//! Config writers for `aegis init`: merge an `aegis` MCP server entry into the
//! config file of each supported agentic tool. Vendored into the `aegis` bin
//! via `#[path]`, so it is not part of the compiler's own module graph.

use std::fs;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Opencode,
    Claude,
    Cursor,
    Vscode,
    Windsurf,
    Codex,
}

pub const TOOLS: &[(&str, Tool)] = &[
    ("opencode", Tool::Opencode),
    ("claude", Tool::Claude),
    ("cursor", Tool::Cursor),
    ("vscode", Tool::Vscode),
    ("windsurf", Tool::Windsurf),
    ("codex", Tool::Codex),
];

impl Tool {
    pub fn from_name(name: &str) -> Option<Tool> {
        TOOLS
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, t)| *t)
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Opencode => "opencode",
            Tool::Claude => "claude",
            Tool::Cursor => "cursor",
            Tool::Vscode => "vscode",
            Tool::Windsurf => "windsurf",
            Tool::Codex => "codex",
        }
    }

    /// Project-scope config path, relative to the working directory.
    pub fn project_rel(self) -> &'static str {
        match self {
            Tool::Opencode => "opencode.json",
            Tool::Claude => ".mcp.json",
            Tool::Cursor => ".cursor/mcp.json",
            Tool::Vscode => ".vscode/mcp.json",
            Tool::Windsurf => "mcp_config.json",
            Tool::Codex => ".codex/config.toml",
        }
    }

    /// Global-scope config path, relative to the user's home directory.
    /// `None` when the tool has no stable per-user location.
    pub fn global_rel(self) -> Option<&'static str> {
        match self {
            Tool::Opencode => Some(".config/opencode/opencode.json"),
            Tool::Claude => Some(".claude.json"),
            Tool::Cursor => Some(".cursor/mcp.json"),
            Tool::Windsurf => Some(".codeium/windsurf/mcp_config.json"),
            Tool::Codex => Some(".codex/config.toml"),
            Tool::Vscode => None,
        }
    }
}

fn fwd(s: &str) -> String {
    s.replace('\\', "/")
}

/// Write (merging into any existing file) the `aegis` MCP entry for `tool` at
/// `path`. `mcp` is the absolute path to the `aegis-mcp` server; `cc` is an
/// optional C compiler path exported as `AEGIS_CC`.
pub fn write_config(
    tool: Tool,
    path: &Path,
    mcp: &Path,
    cc: Option<&str>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {}", parent.display(), e))?;
        }
    }
    match tool {
        Tool::Codex => write_codex(path, mcp, cc),
        _ => write_json(tool, path, mcp, cc),
    }
}

fn read_json_object(path: &Path) -> Result<serde_json::Value, String> {
    if !path.exists() {
        return Ok(serde_json::json!({}));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {}", path.display(), e))?;
    if text.trim().is_empty() {
        return Ok(serde_json::Value::Object(serde_json::Map::new()));
    }
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: invalid JSON: {}", path.display(), e))?;
    if !value.is_object() {
        return Err(format!("{}: expected a JSON object at the top level", path.display()));
    }
    Ok(value)
}

fn write_json(tool: Tool, path: &Path, mcp: &Path, cc: Option<&str>) -> Result<(), String> {
    let mut root = read_json_object(path)?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| format!("{}: expected a JSON object", path.display()))?;

    let mcp_path = fwd(&mcp.to_string_lossy());
    let env = match cc {
        Some(cc) => serde_json::json!({ "AEGIS_CC": fwd(cc) }),
        None => serde_json::json!({}),
    };

    let (key, entry) = match tool {
        Tool::Opencode => {
            if !obj.contains_key("$schema") {
                obj.insert(
                    "$schema".to_string(),
                    serde_json::Value::String("https://opencode.ai/config.json".to_string()),
                );
            }
            (
                "mcp",
                serde_json::json!({
                    "type": "local",
                    "command": [mcp_path],
                    "enabled": true,
                    "environment": env,
                }),
            )
        }
        Tool::Claude | Tool::Cursor | Tool::Windsurf => (
            "mcpServers",
            serde_json::json!({ "command": mcp_path, "args": [], "env": env }),
        ),
        Tool::Vscode => (
            "servers",
            serde_json::json!({ "type": "stdio", "command": mcp_path, "args": [], "env": env }),
        ),
        Tool::Codex => unreachable!(),
    };

    if !obj.get(key).map(|v| v.is_object()).unwrap_or(false) {
        obj.insert(key.to_string(), serde_json::json!({}));
    }
    let servers = obj
        .get_mut(key)
        .and_then(|v| v.as_object_mut())
        .ok_or_else(|| format!("{}: '{}' is not an object", path.display(), key))?;
    servers.insert("aegis".to_string(), entry);

    let mut text = serde_json::to_string_pretty(&root).map_err(|e| format!("encode: {}", e))?;
    text.push('\n');
    fs::write(path, text).map_err(|e| format!("write {}: {}", path.display(), e))
}

fn toml_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn write_codex(path: &Path, mcp: &Path, cc: Option<&str>) -> Result<(), String> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut kept = String::new();
    let mut skipping = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            skipping = trimmed.starts_with("[mcp_servers.aegis]")
                || trimmed.starts_with("[mcp_servers.aegis.");
        }
        if !skipping {
            kept.push_str(line);
            kept.push('\n');
        }
    }

    let mut out = kept.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("[mcp_servers.aegis]\n");
    out.push_str(&format!("command = \"{}\"\n", toml_escape(&fwd(&mcp.to_string_lossy()))));
    out.push_str("args = []\n");
    if let Some(cc) = cc {
        out.push_str(&format!(
            "env = {{ AEGIS_CC = \"{}\" }}\n",
            toml_escape(&fwd(cc))
        ));
    }

    fs::write(path, out).map_err(|e| format!("write {}: {}", path.display(), e))
}
