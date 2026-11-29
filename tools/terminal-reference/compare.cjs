const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');
const { Terminal } = require('@xterm/headless');
const root = path.resolve(__dirname, '../..');
const write = (terminal, bytes) => new Promise(resolve => terminal.write(bytes, resolve));
const snapshot = terminal => ({
  rows: Array.from({ length: terminal.rows }, (_, row) => terminal.buffer.active
    .getLine(terminal.buffer.active.baseY + row).translateToString(true)),
  cursor: [terminal.buffer.active.cursorY, Math.min(terminal.cols - 1, terminal.buffer.active.cursorX)],
});
(async () => {
  const files = fs.readdirSync(path.join(root, 'tests/traces')).filter(name => name.endsWith('.jsonl'));
  assert(files.length >= 3);
  for (const file of files) {
    const filename = path.join(root, 'tests/traces', file);
    const terminal = new Terminal({ cols: 80, rows: 24, allowProposedApi: true });
    const screens = [];
    for (const line of fs.readFileSync(filename, 'utf8').trim().split('\n')) {
      const event = JSON.parse(line);
      if (event.type === 'resize') terminal.resize(event.cols, event.rows);
      if (event.type === 'output') await write(terminal, Buffer.from(event.data_base64, 'base64'));
      if (event.type === 'checkpoint') {
        const actual = snapshot(terminal);
        if (event.expected) assert.deepEqual(actual, event.expected, `${file}: reference checkpoint`);
        screens.push(actual);
      }
    }
    if (!screens.length) screens.push(snapshot(terminal));
    const actual = JSON.parse(execFileSync('cargo', ['run', '--quiet', '--locked', '--example', 'replay-trace', '--', filename], { cwd: root, encoding: 'utf8' }));
    assert.deepEqual(actual, screens, `${file}: term differs from xterm.js`);
    console.log(`${file}: ${screens.length} independent checkpoints passed`);
    terminal.dispose();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
