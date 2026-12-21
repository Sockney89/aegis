const vscode = require('vscode');
const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');
const { LanguageClient } = require('vscode-languageclient/node');

let client = null;
let output = null;
let serverOutput = null;
let checkDiagnostics = null;

function exeName(base) {
    return process.platform === 'win32' ? base + '.exe' : base;
}

function isFile(p) {
    try { return fs.statSync(p).isFile(); } catch (e) { return false; }
}

function isDirectory(p) {
    try { return fs.statSync(p).isDirectory(); } catch (e) { return false; }
}

function workspaceRoot() {
    const folders = vscode.workspace.workspaceFolders;
    if (folders && folders.length > 0 && folders[0].uri.scheme === 'file') {
        return folders[0].uri.fsPath;
    }
    return undefined;
}

function workspaceCandidates(relative) {
    const out = [];
    for (const folder of vscode.workspace.workspaceFolders || []) {
        if (folder.uri.scheme === 'file') out.push(path.join(folder.uri.fsPath, relative));
    }
    return out;
}

function resolveConfigured(value, names) {
    if (isDirectory(value)) {
        for (const name of names) {
            const candidate = path.join(value, exeName(name));
            if (isFile(candidate)) return candidate;
        }
        return null;
    }
    return value;
}

function findLsp() {
    const cfg = vscode.workspace.getConfiguration('aegis');
    const configured = (cfg.get('lspPath') || '').trim();
    if (configured && configured !== 'aegis-lsp') {
        return resolveConfigured(configured, ['aegis-lsp']) || configured;
    }
    for (const profile of ['release', 'debug']) {
        for (const candidate of workspaceCandidates(path.join('compiler', 'target', profile, exeName('aegis-lsp')))) {
            if (isFile(candidate)) return candidate;
        }
    }
    return configured || 'aegis-lsp';
}

function findCompiler() {
    const cfg = vscode.workspace.getConfiguration('aegis');
    const configured = (cfg.get('compilerPath') || '').trim();
    if (configured && configured !== 'compiler') {
        return resolveConfigured(configured, ['aegis', 'compiler']) || configured;
    }
    for (const profile of ['release', 'debug']) {
        for (const name of ['aegis', 'compiler']) {
            for (const candidate of workspaceCandidates(path.join('compiler', 'target', profile, exeName(name)))) {
                if (isFile(candidate)) return candidate;
            }
        }
    }
    return configured || 'compiler';
}

async function startClient() {
    if (client) return client;
    const command = findLsp();
    output.appendLine('Starting Aegis language server: ' + command);
    const serverOptions = {
        command,
        args: [],
        options: { cwd: workspaceRoot() }
    };
    const clientOptions = {
        documentSelector: [
            { language: 'aegis', scheme: 'file' },
            { language: 'aegis', scheme: 'untitled' }
        ],
        outputChannel: serverOutput
    };
    client = new LanguageClient('aegis', 'Aegis Language Server', serverOptions, clientOptions);
    try {
        await client.start();
        output.appendLine('Aegis language server ready.');
    } catch (e) {
        client = null;
        const message = (e && e.message) ? e.message : String(e);
        output.appendLine('Aegis language server failed: ' + message);
        const pick = await vscode.window.showErrorMessage(
            'Aegis language server failed to start (' + command + ').',
            'Show Output', 'Open Settings'
        );
        if (pick === 'Show Output') output.show(true);
        if (pick === 'Open Settings') {
            vscode.commands.executeCommand('workbench.action.openSettings', 'aegis.lspPath');
        }
    }
    return client;
}

async function stopClient() {
    if (!client) return;
    const current = client;
    client = null;
    await current.stop();
}

function runCompiler(args, cwd) {
    return new Promise((resolve) => {
        const command = findCompiler();
        output.appendLine('> ' + command + ' ' + args.join(' '));
        let child;
        try {
            child = spawn(command, args, { cwd });
        } catch (e) {
            resolve({ code: -1, stdout: '', stderr: e.message });
            return;
        }
        let stdout = '';
        let stderr = '';
        let settled = false;
        const finish = (code) => {
            if (settled) return;
            settled = true;
            resolve({ code, stdout, stderr });
        };
        if (child.stdout) {
            child.stdout.on('data', (d) => {
                const s = d.toString();
                stdout += s;
                output.append(s);
            });
        }
        if (child.stderr) {
            child.stderr.on('data', (d) => {
                const s = d.toString();
                stderr += s;
                output.append(s);
            });
        }
        child.on('error', (e) => {
            stderr += e.message;
            finish(-1);
        });
        child.on('close', (code) => finish(code === null ? -1 : code));
    });
}

function activeAegisEditor() {
    const editor = vscode.window.activeTextEditor;
    if (!editor || editor.document.languageId !== 'aegis') {
        vscode.window.showWarningMessage('Open an Aegis file first.');
        return null;
    }
    return editor;
}

function toDiagnostic(d) {
    const line = Math.max((d.line || 1) - 1, 0);
    const col = Math.max((d.col || 1) - 1, 0);
    const range = new vscode.Range(line, col, line, col + 1);
    const severity = d.severity === 'warning'
        ? vscode.DiagnosticSeverity.Warning
        : vscode.DiagnosticSeverity.Error;
    const diagnostic = new vscode.Diagnostic(range, d.message || 'Aegis error', severity);
    diagnostic.source = 'aegis';
    if (d.code) diagnostic.code = d.code;
    return diagnostic;
}

async function buildCommand() {
    const editor = activeAegisEditor();
    if (!editor) return;
    if (editor.document.isUntitled) {
        vscode.window.showWarningMessage('Save the file before building.');
        return;
    }
    await editor.document.save();
    const file = editor.document.fileName;
    const out = file.replace(/\.aegis$/, process.platform === 'win32' ? '.exe' : '');
    const result = await runCompiler([file, '--emit-exe', out], path.dirname(file));
    if (result.code === 0) {
        vscode.window.showInformationMessage('Aegis build succeeded: ' + out);
    } else {
        vscode.window.showErrorMessage('Aegis build failed. See the Aegis output for details.');
        output.show(true);
    }
}

async function checkCommand() {
    const editor = activeAegisEditor();
    if (!editor) return;
    if (editor.document.isUntitled) {
        vscode.window.showWarningMessage('Save the file before checking.');
        return;
    }
    await editor.document.save();
    const file = editor.document.fileName;
    const uri = editor.document.uri;
    checkDiagnostics.clear();
    const result = await runCompiler([file, '--check', '--json'], path.dirname(file));
    let report = null;
    try { report = JSON.parse(result.stdout); } catch (e) { report = null; }
    if (!report) {
        vscode.window.showErrorMessage('Aegis check failed: ' + (result.stderr.trim() || 'no compiler output'));
        output.show(true);
        return;
    }
    const diagnostics = (report.diagnostics || []).map(toDiagnostic);
    checkDiagnostics.set(uri, diagnostics);
    if (report.ok) {
        vscode.window.showInformationMessage('Aegis check passed.');
    } else {
        const count = diagnostics.length;
        vscode.window.showWarningMessage('Aegis check found ' + count + ' issue' + (count === 1 ? '' : 's') + '.');
    }
}

function activate(context) {
    output = vscode.window.createOutputChannel('Aegis');
    serverOutput = vscode.window.createOutputChannel('Aegis Language Server');
    checkDiagnostics = vscode.languages.createDiagnosticCollection('aegis-check');
    context.subscriptions.push(output, serverOutput, checkDiagnostics);

    context.subscriptions.push(
        vscode.commands.registerCommand('aegis.build', buildCommand),
        vscode.commands.registerCommand('aegis.check', checkCommand),
        vscode.commands.registerCommand('aegis.showOutput', () => output.show()),
        vscode.commands.registerCommand('aegis.restartServer', async () => {
            await stopClient();
            await startClient();
        })
    );

    context.subscriptions.push(vscode.workspace.onDidChangeConfiguration(async (e) => {
        if (!e.affectsConfiguration('aegis.lspPath')) return;
        await stopClient();
        await startClient();
    }));

    startClient();
}

async function deactivate() {
    await stopClient();
}

module.exports = { activate, deactivate };
