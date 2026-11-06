use compiler::ast;
use compiler::lexer::Lexer;
use compiler::monomorphize;
use compiler::parser::Parser;
use compiler::semantic::Analyzer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Serialize)]
struct RpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Value>,
}

fn read_message() -> Option<String> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = rest.trim().parse().ok();
        }
    }
    let n = content_length?;
    let mut buf = vec![0u8; n];
    use std::io::Read;
    reader.read_exact(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn write_message(msg: &str) {
    let out = format!("Content-Length: {}\r\n\r\n{}", msg.len(), msg);
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(out.as_bytes());
    let _ = stdout.flush();
}

fn analyze(text: &str) -> Vec<Value> {
    // lex
    let mut lexer = Lexer::new(text);
    let tokens = match lexer.tokenize() {
        Ok(t) => t,
        Err(e) => {
            return vec![json!({
                "range": {"start":{"line": e.line.saturating_sub(1), "character": e.col.saturating_sub(1)},
                          "end":{"line": e.line.saturating_sub(1), "character": e.col.saturating_sub(1)}},
                "severity": 1,
                "source": "aegis",
                "message": e.message,
            })];
        }
    };
    // parse
    let mut parser = Parser::new(tokens);
    let program = match parser.parse_program() {
        Ok(p) => p,
        Err(e) => {
            return vec![json!({
                "range": {"start":{"line": e.line.saturating_sub(1), "character": e.col.saturating_sub(1)},
                          "end":{"line": e.line.saturating_sub(1), "character": e.col.saturating_sub(1)}},
                "severity": 1,
                "source": "aegis",
                "message": e.message,
            })];
        }
    };
    let program = ast::Program { items: program.items };
    let program = monomorphize::monomorphize(&program);
    let program = &program;
    let mut analyzer = Analyzer::new();
    analyzer.check_program(program);
    analyzer
        .diagnostics
        .iter()
        .map(|d| {
            json!({
                "range": {"start":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)},
                          "end":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)}},
                "severity": 1,
                "source": "aegis",
                "message": format!("[{}] {}", d.category, d.message),
            })
        })
        .collect()
}

fn main() {
    let mut documents: HashMap<String, String> = HashMap::new();
    loop {
        let msg = match read_message() {
            Some(m) => m,
            None => break,
        };
        let req: RpcRequest = match serde_json::from_str(&msg) {
            Ok(r) => r,
            Err(_) => continue,
        };
        match req.method.as_str() {
            "initialize" => {
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(json!({
                        "capabilities": {
                            "textDocumentSync": 1,
                            "hoverProvider": false,
                            "completionProvider": {"triggerCharacters": ["."]},
                            "diagnosticProvider": {"interFileDependencies": false, "workspaceDiagnostics": false}
                        },
                        "serverInfo": {"name": "aegis-lsp", "version": "0.2.0"}
                    })),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "initialized" => {}
            "textDocument/didOpen" => {
                if let Some(p) = req.params {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let text = p["textDocument"]["text"].as_str().unwrap_or("").to_string();
                    documents.insert(uri.clone(), text.clone());
                    // publish diagnostics
                    let diags = analyze(&text);
                    let notif = json!({
                        "jsonrpc": "2.0",
                        "method": "textDocument/publishDiagnostics",
                        "params": {"uri": uri, "diagnostics": diags}
                    });
                    write_message(&notif.to_string());
                }
            }
            "textDocument/didChange" => {
                if let Some(p) = req.params {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    if let Some(changes) = p["contentChanges"].as_array() {
                        if let Some(c) = changes.last() {
                            let text = c["text"].as_str().unwrap_or("").to_string();
                            documents.insert(uri.clone(), text.clone());
                            let diags = analyze(&text);
                            let notif = json!({
                                "jsonrpc": "2.0",
                                "method": "textDocument/publishDiagnostics",
                                "params": {"uri": uri, "diagnostics": diags}
                            });
                            write_message(&notif.to_string());
                        }
                    }
                }
            }
            "textDocument/didClose" => {
                if let Some(p) = req.params {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    documents.remove(&uri);
                }
            }
            "shutdown" => {
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(Value::Null),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "exit" => break,
            _ => {
                if let Some(id) = req.id {
                    let resp = RpcResponse {
                        jsonrpc: "2.0",
                        id,
                        result: Some(Value::Null),
                        error: None,
                    };
                    write_message(&serde_json::to_string(&resp).unwrap());
                }
            }
        }
    }
}
