const { spawn } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const TIMEOUT_MS = 15000;

function exeName(base) {
    return process.platform === 'win32' ? base + '.exe' : base;
}

function findLsp() {
    if (process.env.AEGIS_LSP) return process.env.AEGIS_LSP;
    const repo = path.resolve(__dirname, '..', '..');
    for (const profile of ['release', 'debug']) {
        const candidate = path.join(repo, 'compiler', 'target', profile, exeName('aegis-lsp'));
        if (fs.existsSync(candidate)) return candidate;
    }
    return 'aegis-lsp';
}

function frame(message) {
    const body = JSON.stringify(message);
    return 'Content-Length: ' + Buffer.byteLength(body) + '\r\n\r\n' + body;
}

function main() {
    const command = findLsp();
    if (command === 'aegis-lsp') {
        console.log('SKIP: aegis-lsp not found (set AEGIS_LSP or build compiler/target/release/aegis-lsp)');
        process.exit(0);
    }
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'aegis-lsp-smoke-'));
    const file = path.join(dir, 'smoke.aegis');
    const uri = 'file:///' + file.replace(/\\/g, '/');
    const source = 'struct Smoke { }\n\nimpl Smoke {\n    fn main(self) -> Int {\n        let x: Int = "not an int"\n        let padded = "x".pad_left(3, " ")\n        return x\n    }\n}\n';

    const child = spawn(command, [], { stdio: ['pipe', 'pipe', 'inherit'], cwd: path.resolve(__dirname, '..', '..') });
    let buffer = '';
    let nextId = 1;
    const pending = new Map();
    const failures = [];
    const diagnosticsWaiters = [];
    let finished = false;

    const fail = (message) => {
        failures.push(message);
        finish();
    };
    const timer = setTimeout(() => fail('timed out waiting for the language server'), TIMEOUT_MS);

    function finish() {
        if (finished) return;
        finished = true;
        clearTimeout(timer);
        try { child.stdin.write(frame({ jsonrpc: '2.0', id: nextId++, method: 'shutdown' })); } catch (e) {}
        try { child.stdin.write(frame({ jsonrpc: '2.0', method: 'exit' })); } catch (e) {}
        const done = () => {
            fs.rmSync(dir, { recursive: true, force: true });
            if (failures.length > 0) {
                for (const f of failures) console.error('FAIL: ' + f);
                process.exit(1);
            }
            console.log('LSP smoke test OK');
            process.exit(0);
        };
        child.on('exit', done);
        setTimeout(() => { child.kill(); done(); }, 3000).unref();
    }

    const request = (method, params) => new Promise((resolve, reject) => {
        const id = nextId++;
        pending.set(id, { resolve, reject });
        child.stdin.write(frame({ jsonrpc: '2.0', id, method, params }));
    });

    const notify = (method, params) => {
        child.stdin.write(frame({ jsonrpc: '2.0', method, params }));
    };

    const waitForDiagnostics = () => new Promise((resolve) => diagnosticsWaiters.push(resolve));

    child.on('error', (e) => fail('spawn failed: ' + e.message));

    child.stdout.on('data', (chunk) => {
        buffer += chunk.toString();
        while (true) {
            const headerEnd = buffer.indexOf('\r\n\r\n');
            if (headerEnd === -1) break;
            const header = buffer.slice(0, headerEnd);
            const match = header.match(/Content-Length:\s*(\d+)/i);
            if (!match) { buffer = buffer.slice(headerEnd + 4); continue; }
            const length = parseInt(match[1], 10);
            const start = headerEnd + 4;
            if (buffer.length < start + length) break;
            const body = buffer.slice(start, start + length);
            buffer = buffer.slice(start + length);
            let message;
            try { message = JSON.parse(body); } catch (e) { fail('bad JSON from server: ' + e.message); return; }
            if (message.id !== undefined && pending.has(message.id)) {
                const handler = pending.get(message.id);
                pending.delete(message.id);
                handler.resolve(message);
            } else if (message.method === 'textDocument/publishDiagnostics') {
                while (diagnosticsWaiters.length > 0) diagnosticsWaiters.shift()(message.params);
            }
        }
    });

    const doc = { uri };
    const position = { line: 4, character: 12 };

    (async () => {
        const init = await request('initialize', {
            processId: process.pid,
            rootUri: null,
            capabilities: {}
        });
        const caps = (init.result && init.result.capabilities) || {};
        for (const name of [
            'hoverProvider', 'completionProvider', 'signatureHelpProvider', 'definitionProvider',
            'semanticTokensProvider', 'documentSymbolProvider', 'referencesProvider',
            'renameProvider', 'foldingRangeProvider'
        ]) {
            if (!caps[name]) fail('server missing capability: ' + name);
        }
        notify('initialized', {});
        notify('textDocument/didOpen', {
            textDocument: { uri, languageId: 'aegis', version: 1, text: source }
        });

        const diagnostics = (await waitForDiagnostics()).diagnostics || [];
        if (diagnostics.length === 0) {
            fail('expected diagnostics for a type mismatch, got none');
        } else if (!diagnostics.some((d) => d.severity === 1)) {
            fail('expected at least one error diagnostic');
        }

        const hover = await request('textDocument/hover', {
            textDocument: doc,
            position: { line: 5, character: 26 }
        });
        const contents = hover.result && hover.result.contents;
        const hoverText = String((contents && contents.value) || contents || '');
        if (!hoverText.includes('Left-pad')) {
            fail('hover on a stdlib method returned no documentation: ' + JSON.stringify(hover.result));
        }

        const symbols = await request('textDocument/documentSymbol', { textDocument: doc });
        const names = (symbols.result || []).map((s) => s.name);
        for (const expected of ['Smoke', 'main']) {
            if (!names.includes(expected)) fail('documentSymbol missing ' + expected + ' in ' + JSON.stringify(names));
        }

        const folding = await request('textDocument/foldingRange', { textDocument: doc });
        if (!Array.isArray(folding.result) || folding.result.length < 2) {
            fail('expected at least two folding ranges, got ' + JSON.stringify(folding.result));
        }

        const refs = await request('textDocument/references', {
            textDocument: doc,
            position,
            context: { includeDeclaration: true }
        });
        if (!Array.isArray(refs.result) || refs.result.length < 2) {
            fail('expected at least two references to x, got ' + JSON.stringify(refs.result));
        }

        const rename = await request('textDocument/rename', { textDocument: doc, position, newName: 'renamed' });
        const changes = (rename.result && rename.result.changes) || {};
        const edits = Object.values(changes).flat();
        if (edits.length < 2 || !edits.every((e) => e.newText === 'renamed')) {
            fail('rename did not produce the expected edits: ' + JSON.stringify(rename.result));
        }

        finish();
    })().catch((e) => fail(e.message));
}

main();
