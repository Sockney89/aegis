const vscode = require('vscode');
const { spawn, exec } = require('child_process');
const fs = require('fs');
const path = require('path');

let proc = null;
let buffer = '';
const pending = new Map();
let nextId = 1;
let diagCollection = null;
const output = vscode.window.createOutputChannel('Aegis');

// Semantic token legend (must match server)
const tokenTypes = ['namespace','type','class','enum','interface','struct','typeParameter','parameter','variable','property','enumMember','event','function','method','macro','keyword','modifier','comment','string','number','regexp','operator','decorator'];
const legend = new vscode.SemanticTokensLegend(tokenTypes, []);

function findLsp() {
    const cfg = vscode.workspace.getConfiguration('aegis');
    const p = cfg.get('lspPath');
    if (p) {
        if (fs.existsSync(p) && fs.statSync(p).isDirectory()) {
            const exe = path.join(p, 'aegis-lsp.exe');
            if (fs.existsSync(exe)) return exe;
            return path.join(p, 'aegis-lsp');
        }
        if (fs.existsSync(p)) return p;
    }
    const candidates = [
        'C:\\Users\\' + (process.env.USERNAME || '') + '\\AppData\\Local\\Aegis\\bin\\aegis-lsp.exe',
        'D:\\opencode\\aegis\\compiler\\target\\release\\aegis-lsp.exe',
        'aegis-lsp'
    ];
    for (const c of candidates) {
        if (c === 'aegis-lsp') return c;
        if (fs.existsSync(c)) return c;
    }
    return 'aegis-lsp';
}

function compilerPath() {
    const cfg = vscode.workspace.getConfiguration('aegis');
    const p = cfg.get('compilerPath');
    if (p && fs.existsSync(p) && fs.statSync(p).isDirectory()) {
        return path.join(p, 'compiler.exe');
    }
    if (p && fs.existsSync(p)) return p;
    return 'compiler';
}

function startLsp() {
    if (proc) {
        try { if (proc.killed) proc = null; } catch (e) { proc = null; }
    }
    if (proc) return proc;
    const cmd = findLsp();
    output.appendLine('Starting LSP: ' + cmd);
    output.show(true);
    try {
        proc = spawn(cmd, [], { stdio: ['pipe', 'pipe', 'pipe'] });
    } catch (e) {
        output.appendLine('Failed to spawn: ' + e.message);
        vscode.window.showErrorMessage('Aegis LSP failed to start: ' + e.message);
        return null;
    }
    proc.on('error', (e) => {
        output.appendLine('LSP spawn error: ' + e.message);
        vscode.window.showErrorMessage('Aegis LSP not found. Set aegis.lspPath to full path of aegis-lsp.exe');
        proc = null;
    });
    proc.stderr.on('data', (d) => output.appendLine('LSP stderr: ' + d.toString()));
    proc.stdout.on('data', (data) => {
        buffer += data.toString();
        while (true) {
            const headerEnd = buffer.indexOf('\r\n\r\n');
            if (headerEnd === -1) break;
            const header = buffer.slice(0, headerEnd);
            const m = header.match(/Content-Length:\s*(\d+)/i);
            if (!m) { buffer = buffer.slice(headerEnd + 4); continue; }
            const len = parseInt(m[1], 10);
            const msgStart = headerEnd + 4;
            if (buffer.length < msgStart + len) break;
            const body = buffer.slice(msgStart, msgStart + len);
            buffer = buffer.slice(msgStart + len);
            try {
                const msg = JSON.parse(body);
                if (msg.id !== undefined && pending.has(msg.id)) {
                    pending.get(msg.id)(msg);
                    pending.delete(msg.id);
                } else if (msg.method === 'textDocument/publishDiagnostics') {
                    const uri = vscode.Uri.parse(msg.params.uri);
                    const diags = (msg.params.diagnostics || []).map((d) => {
                        const range = new vscode.Range(
                            d.range.start.line, d.range.start.character,
                            d.range.end.line, d.range.end.character
                        );
                        const sev = d.severity === 1 ? vscode.DiagnosticSeverity.Error : vscode.DiagnosticSeverity.Warning;
                        return new vscode.Diagnostic(range, d.message, sev);
                    });
                    diagCollection.set(uri, diags);
                }
            } catch (e) { output.appendLine('Parse error: ' + e.message); }
        }
    });
    proc.on('exit', (code) => { output.appendLine('LSP exited: ' + code); proc = null; });
    sendRequest('initialize', { capabilities: {} }).then(() => {
        sendNotification('initialized', {});
        output.appendLine('LSP initialized OK');
    }).catch((e) => output.appendLine('Init failed: ' + e));
    return proc;
}

function sendRequest(method, params) {
    return new Promise((resolve, reject) => {
        if (!proc) { reject(new Error('no proc')); return; }
        const id = nextId++;
        const msg = JSON.stringify({ jsonrpc: '2.0', id, method, params });
        pending.set(id, resolve);
        const header = `Content-Length: ${Buffer.byteLength(msg)}\r\n\r\n`;
        proc.stdin.write(header + msg);
        setTimeout(() => { if (pending.has(id)) { pending.delete(id); reject(new Error('timeout')); } }, 10000);
    });
}

function sendNotification(method, params) {
    if (!proc) return;
    const msg = JSON.stringify({ jsonrpc: '2.0', method, params });
    const header = `Content-Length: ${Buffer.byteLength(msg)}\r\n\r\n`;
    proc.stdin.write(header + msg);
}

function toLspPosition(pos) { return { line: pos.line, character: pos.character }; }

function activate(context) {
    diagCollection = vscode.languages.createDiagnosticCollection('aegis');
    startLsp();

    // Hover
    const hoverProvider = vscode.languages.registerHoverProvider('aegis', {
        provideHover(document, position) {
            if (!proc) return null;
            return sendRequest('textDocument/hover', {
                textDocument: { uri: document.uri.toString() },
                position: toLspPosition(position)
            }).then((resp) => {
                if (resp && resp.result && resp.result.contents) {
                    const c = resp.result.contents;
                    const md = typeof c === 'string' ? c : (c.value || '');
                    if (md) return new vscode.Hover(new vscode.MarkdownString(md));
                }
                return null;
            }).catch(() => null);
        }
    });

    // Completion
    const completionProvider = vscode.languages.registerCompletionItemProvider('aegis', {
        provideCompletionItems(document, position) {
            if (!proc) return [];
            return sendRequest('textDocument/completion', {
                textDocument: { uri: document.uri.toString() },
                position: toLspPosition(position)
            }).then((resp) => {
                if (resp && resp.result && Array.isArray(resp.result)) {
                    return resp.result.map((it) => {
                        const item = new vscode.CompletionItem(it.label);
                        item.kind = it.kind === 14 ? vscode.CompletionItemKind.Keyword :
                                    it.kind === 3 ? vscode.CompletionItemKind.Function :
                                    it.kind === 2 ? vscode.CompletionItemKind.Method :
                                    it.kind === 5 ? vscode.CompletionItemKind.Field :
                                    vscode.CompletionItemKind.Class;
                        return item;
                    });
                }
                return [];
            }).catch(() => []);
        }
    }, '.', ':');

    // Signature help
    const sigProvider = vscode.languages.registerSignatureHelpProvider('aegis', {
        provideSignatureHelp(document, position) {
            if (!proc) return null;
            return sendRequest('textDocument/signatureHelp', {
                textDocument: { uri: document.uri.toString() },
                position: toLspPosition(position)
            }).then((resp) => {
                if (resp && resp.result && resp.result.signatures) {
                    const help = new vscode.SignatureHelp();
                    help.signatures = resp.result.signatures.map((s) => {
                        const sig = new vscode.SignatureInformation(s.label);
                        return sig;
                    });
                    help.activeSignature = resp.result.activeSignature || 0;
                    help.activeParameter = resp.result.activeParameter || 0;
                    return help;
                }
                return null;
            }).catch(() => null);
        }
    }, '(', ',');

    // Semantic tokens
    const semTokProvider = vscode.languages.registerDocumentSemanticTokensProvider('aegis', {
        provideDocumentSemanticTokens(document) {
            if (!proc) return null;
            return sendRequest('textDocument/semanticTokens/full', {
                textDocument: { uri: document.uri.toString() }
            }).then((resp) => {
                if (resp && resp.result && resp.result.data) {
                    const data = resp.result.data;
                    const builder = new vscode.SemanticTokensBuilder(legend);
                    let line = 0, col = 0;
                    for (let i = 0; i < data.length; i += 5) {
                        const dl = data[i], dc = data[i+1], len = data[i+2], ty = data[i+3];
                        line += dl;
                        if (dl > 0) col = dc; else col += dc;
                        builder.push(line, col, len, ty, 0);
                    }
                    return builder.build();
                }
                return null;
            }).catch(() => null);
        }
    }, legend);

    // Go to definition
    const defProvider = vscode.languages.registerDefinitionProvider('aegis', {
        provideDefinition(document, position) {
            if (!proc) return null;
            return sendRequest('textDocument/definition', {
                textDocument: { uri: document.uri.toString() },
                position: toLspPosition(position)
            }).then((resp) => {
                if (resp && resp.result) {
                    const r = resp.result;
                    if (r.uri) {
                        return new vscode.Location(vscode.Uri.parse(r.uri), new vscode.Range(
                            r.range.start.line, r.range.start.character,
                            r.range.end.line, r.range.end.character
                        ));
                    }
                    if (Array.isArray(r)) {
                        return r.map((l) => new vscode.Location(vscode.Uri.parse(l.uri), new vscode.Range(
                            l.range.start.line, l.range.start.character,
                            l.range.end.line, l.range.end.character
                        )));
                    }
                }
                return null;
            }).catch(() => null);
        }
    });

    // Document sync
    vscode.workspace.onDidOpenTextDocument((doc) => {
        if (doc.languageId !== 'aegis') return;
        startLsp();
        sendNotification('textDocument/didOpen', {
            textDocument: { uri: doc.uri.toString(), languageId: 'aegis', version: doc.version, text: doc.getText() }
        });
    });
    vscode.workspace.onDidChangeTextDocument((e) => {
        if (e.document.languageId !== 'aegis') return;
        sendNotification('textDocument/didChange', {
            textDocument: { uri: e.document.uri.toString(), version: e.document.version },
            contentChanges: [{ text: e.document.getText() }]
        });
    });
    vscode.workspace.onDidCloseTextDocument((doc) => {
        if (doc.languageId !== 'aegis') return;
        sendNotification('textDocument/didClose', {
            textDocument: { uri: doc.uri.toString() }
        });
    });

    vscode.workspace.textDocuments.forEach((doc) => {
        if (doc.languageId === 'aegis') {
            sendNotification('textDocument/didOpen', {
                textDocument: { uri: doc.uri.toString(), languageId: 'aegis', version: doc.version, text: doc.getText() }
            });
        }
    });

    const build = vscode.commands.registerCommand('aegis.build', () => {
        const editor = vscode.window.activeTextEditor;
        if (!editor) return;
        const file = editor.document.fileName;
        const out = file.replace(/\.aegis$/, '.exe');
        const cp = compilerPath();
        let files = [file];
        try {
            const dir = path.dirname(file);
            const siblings = fs.readdirSync(dir).filter(f => f.endsWith('.aegis') && path.join(dir, f) !== file);
            files = [file].concat(siblings.map(f => path.join(dir, f)));
        } catch (e) {}
        const cmd = `"${cp}" ${files.map(f => '"' + f + '"').join(' ')} --emit-exe "${out}"`;
        output.appendLine('Build: ' + cmd);
        exec(cmd, (err, stdout, stderr) => {
            if (err) vscode.window.showErrorMessage(stderr || err.message);
            else vscode.window.showInformationMessage('Build succeeded: ' + out);
        });
    });
    const check = vscode.commands.registerCommand('aegis.check', () => {
        const editor = vscode.window.activeTextEditor;
        if (!editor) return;
        const file = editor.document.fileName;
        const cp = compilerPath();
        const cmd = `"${cp}" "${file}" --json`;
        exec(cmd, (err, stdout, stderr) => {
            try { const r = JSON.parse(stdout); vscode.window.showInformationMessage(r.ok ? 'OK' : 'Errors: ' + (r.diagnostics||[]).length); }
            catch (e) { vscode.window.showErrorMessage(stderr || stdout); }
        });
    });
    const showOutput = vscode.commands.registerCommand('aegis.showOutput', () => output.show());
    context.subscriptions.push(hoverProvider, completionProvider, sigProvider, semTokProvider, defProvider, diagCollection, build, check, showOutput);
}

function deactivate() {
    if (proc) proc.kill();
}

module.exports = { activate, deactivate };
PY