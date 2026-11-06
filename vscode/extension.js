const vscode = require('vscode');
const { spawn } = require('child_process');

let proc = null;
let buffer = '';
let pending = new Map();
let nextId = 1;

function startLsp() {
    if (proc) return proc;
    proc = spawn('aegis-lsp', [], { stdio: ['pipe', 'pipe', 'pipe'] });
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
                }
            } catch (e) {}
        }
    });
    proc.on('exit', () => { proc = null; });
    // initialize
    sendRequest('initialize', { capabilities: {} }).then(() => {
        sendNotification('initialized', {});
    });
    return proc;
}

function sendRequest(method, params) {
    return new Promise((resolve) => {
        const id = nextId++;
        const msg = JSON.stringify({ jsonrpc: '2.0', id, method, params });
        pending.set(id, resolve);
        const header = `Content-Length: ${Buffer.byteLength(msg)}\r\n\r\n`;
        proc.stdin.write(header + msg);
    });
}

function sendNotification(method, params) {
    const msg = JSON.stringify({ jsonrpc: '2.0', method, params });
    const header = `Content-Length: ${Buffer.byteLength(msg)}\r\n\r\n`;
    proc.stdin.write(header + msg);
}

function toLspPosition(pos) {
    return { line: pos.line, character: pos.character };
}

function activate(context) {
    startLsp();

    // Hover provider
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
            });
        }
    });

    // Completion provider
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
            });
        }
    }, '.', ':');

    // Diagnostics via publishDiagnostics
    // The server pushes diagnostics; listen on stdout already handled above.
    // We need to route publishDiagnostics to VS Code diagnostics collection.
    const diagCollection = vscode.languages.createDiagnosticCollection('aegis');
    // Re-hook stdout to handle notifications
    const origHandler = proc.stdout.listeners('data')[0];
    // We already parse in startLsp; add notification handling there instead.
    // Patch: store collection globally and handle in parse loop.
    global.__aegisDiag = diagCollection;
    // Override stdout data handler to also handle notifications
    proc.stdout.removeAllListeners('data');
    let buf2 = '';
    proc.stdout.on('data', (data) => {
        buf2 += data.toString();
        while (true) {
            const headerEnd = buf2.indexOf('\r\n\r\n');
            if (headerEnd === -1) break;
            const header = buf2.slice(0, headerEnd);
            const m = header.match(/Content-Length:\s*(\d+)/i);
            if (!m) { buf2 = buf2.slice(headerEnd + 4); continue; }
            const len = parseInt(m[1], 10);
            const msgStart = headerEnd + 4;
            if (buf2.length < msgStart + len) break;
            const body = buf2.slice(msgStart, msgStart + len);
            buf2 = buf2.slice(msgStart + len);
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
                    global.__aegisDiag.set(uri, diags);
                }
            } catch (e) {}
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

    // Open already-open documents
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
        exec(`compiler "${file}" --emit-exe "${out}"`, (err, stdout, stderr) => {
            if (err) vscode.window.showErrorMessage(stderr || err.message);
            else vscode.window.showInformationMessage('Build succeeded: ' + out);
        });
    });
    const check = vscode.commands.registerCommand('aegis.check', () => {
        const editor = vscode.window.activeTextEditor;
        if (!editor) return;
        const file = editor.document.fileName;
        exec(`compiler "${file}" --json`, (err, stdout, stderr) => {
            try { const r = JSON.parse(stdout); vscode.window.showInformationMessage(r.ok ? 'OK' : 'Errors: ' + (r.diagnostics||[]).length); }
            catch (e) { vscode.window.showErrorMessage(stderr || stdout); }
        });
    });
    context.subscriptions.push(hoverProvider, completionProvider, diagCollection, build, check);
}

function deactivate() {
    if (proc) proc.kill();
}

module.exports = { activate, deactivate };
PY