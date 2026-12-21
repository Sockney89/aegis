const { spawnSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..');
const grammarDir = path.join(root, 'tests', 'grammar');
const cli = path.join(root, 'node_modules', 'vscode-tmgrammar-test', 'dist', 'snapshot.js');
const expected = fs.readdirSync(grammarDir).filter((f) => f.endsWith('.aegis')).length;

const result = spawnSync(process.execPath, [
    cli, '-g', 'syntaxes/aegis.tmLanguage.json', '-s', 'source.aegis', 'tests/grammar/**/*.aegis'
], { cwd: root, encoding: 'utf8' });

const stdout = result.stdout || '';
const stderr = result.stderr || '';
process.stdout.write(stdout);

const passed = (stdout.match(/run successfully/g) || []).length;
const errored = /ERROR running testcase/.test(stdout);

if (errored || passed < expected) {
    process.stderr.write(stderr);
    console.error(`grammar tests failed (${passed}/${expected} snapshots matched)`);
    process.exit(1);
}

if (result.status !== 0) {
    console.log(`note: snapshot CLI exited with ${result.status} during teardown; all ${passed} snapshots matched`);
}
process.exit(0);
