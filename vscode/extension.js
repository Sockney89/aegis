const vscode = require('vscode');
const { exec } = require('child_process');

function activate(context) {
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
    context.subscriptions.push(build, check);
}

function deactivate() {}

module.exports = { activate, deactivate };
PY