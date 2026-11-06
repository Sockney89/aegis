const vscode = require('vscode');
const { spawn, exec } = require('child_process');
const path = require('path');

let proc = null;
let buffer = '';
const pending = new Map();
let nextId = 1;
let diagCollection = null;
const output = vscode.window.createOutputChannel('Aegis');

function lspPath() {
    const cfg = vscode.workspace.getConfiguration('aegis');
    let p = cfg.get('lspPath');
    if (p) {
        // if a directory was given, append the executable name
        try {
            const fs = require('fs');
            if (fs.statSync(p).isDirectory()) {
                p = p.replace(/\\$/, '') + '\\aegis-lsp.exe';
            }
        } catch (e) {}
        return p;
    }
    // fallback search
    const candidates = [
        'aegis-lsp',
        'C:\\Users\\' + (process.env.USERNAME || '') + '\\AppData\\Local\\Aegis\\bin\\aegis-lsp.exe',
        'D:\\opencode\\aegis\\compiler\\target\\release\\aegis-lsp.exe',
        'D:\\opencode\\aegis\\compiler\\target\\debug\\aegis-lsp.exe'
    ];
    return candidates[0];
}

function compilerPath() {
    const cfg = vscode.workspace.getConfiguration('aegis');
    return cfg.get('compilerPath') || 'compiler';
}

function startLsp() {
    if (proc) return proc;
    const cmd = lspPath();
    output.appendLine('Resolved LSP path: ' + cmd);
    output.appendLine('PATH: ' + (process.env.PATH || '').substring(0,200));
    output.show(true);
    try {
        proc = spawn(cmd, [], { stdio: ['pipe', 'pipe', 'pipe'] });
    } catch (e) {
        output.appendLine('Failed to spawn: ' + e.message);
        vscode.window.showErrorMessage('Aegis LSP failed to start: ' + e.message);
        return null;
    }
    proc.on('error', (e) => {
        output.appendLine('LSP error: ' + e.message);
        vscode.window.showErrorMessage('Aegis LSP error: ' + e.message + ' (is aegis-lsp on PATH?)');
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
        output.appendLine('LSP initialized');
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
        setTimeout(() => { if (pending.has(id)) { pending.delete(id); reject(new Error('timeout')); } }, 5000);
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
                                    vscode.CompletionItemKind.Class;
                        return item;
                    });
                }
                return [];
            }).catch(() => []);
        }
    }, '.', ':');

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
        exec(`"${cp}" "${file}" --emit-exe "${out}"`, (err, stdout, stderr) => {
            if (err) vscode.window.showErrorMessage(stderr || err.message);
            else vscode.window.showInformationMessage('Build succeeded: ' + out);
        });
    });
    const check = vscode.commands.registerCommand('aegis.check', () => {
        const editor = vscode.window.activeTextEditor;
        if (!editor) return;
        const file = editor.document.fileName;
        const cp = compilerPath();
        exec(`"${cp}" "${file}" --json`, (err, stdout, stderr) => {
            try { const r = JSON.parse(stdout); vscode.window.showInformationMessage(r.ok ? 'OK' : 'Errors: ' + (r.diagnostics||[]).length); }
            catch (e) { vscode.window.showErrorMessage(stderr || stdout); }
        });
    });
    const showOutput = vscode.commands.registerCommand('aegis.showOutput', () => output.show());
    context.subscriptions.push(hoverProvider, completionProvider, diagCollection, build, check, showOutput);
}

function deactivate() {
    if (proc) proc.kill();
}

module.exports = { activate, deactivate };
