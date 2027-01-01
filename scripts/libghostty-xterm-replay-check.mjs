import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const require = createRequire(resolve("packages/server/package.json"));
const { Terminal } = require("@xterm/headless");
const terminal = new Terminal({ cols: 80, rows: 24, allowProposedApi: true });
const write = (data) => new Promise((done) => terminal.write(data, done));
const line = (row) => terminal.buffer.active.getLine(row)?.translateToString(true);

try {
  await write(readFileSync(process.argv[2]));
  await write("h");
  assert.equal(terminal.buffer.active.type, "alternate");
  assert.equal(line(0), "full-screen app");
  assert.equal(terminal.modes.bracketedPasteMode, true);

  await write("\x1b[?1049lready");
  assert.equal(terminal.buffer.active.type, "normal");
  assert.equal(line(0), "shell prompt");
  assert.equal(line(1), "ready");
  console.log("xterm restored Ghostty replay, both screens, and bracketed paste mode");
} finally {
  terminal.dispose();
}
