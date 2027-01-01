#!/usr/bin/env bun
// Checks that a running hexu-ui installs a new release of itself and restarts into it, in about 30 s.
//
// Usage: hexu-ui-update-check.ts <package of the new release> <command that starts hexu-ui>...
//
// It stands in for GitHub with a release that holds the package, and passes once hexu-ui, which looks
// for releases only after its start, does so again after the download. It leaves that hexu-ui running.
// Also runs on Node.js 24.
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { basename } from "node:path";

const TIMEOUT_MS = 90_000;
const TAG = "hexu-ui-v9999.0.0";

const [file, program, ...args] = process.argv.slice(2);
if (file === undefined || program === undefined) {
  console.error("usage: hexu-ui-update-check.ts <package of the new release> <command that starts hexu-ui>...");
  process.exit(2);
}
const name = basename(file);
const bytes = readFileSync(file);
const sum = `${createHash("sha256").update(bytes).digest("hex")}  ${name}\n`;

const start = Date.now();
function say(text: string): void {
  console.log(`${((Date.now() - start) / 1000).toFixed(1)} s: ${text}`);
}

let downloads = 0;
const server = createServer((request, response) => {
  const path = request.url ?? "";
  say(path);
  const checkRestart = () => {
    if (downloads > 0) {
      say("hexu-ui restarted after the update");
      process.exit(downloads === 1 ? 0 : 1);
    }
  };
  if (path.startsWith("/repos/hexuai/hexu-ui/releases")) {
    const payload = JSON.stringify([
      {
        tag_name: TAG,
        draft: false,
        prerelease: false,
        assets: [{ name }, { name: `${name}.sha256` }],
      },
    ]);
    response.writeHead(200, { "content-type": "application/json" }).end(payload);
    checkRestart();
  } else if (path.endsWith("/releases/latest")) {
    response.writeHead(302, { location: path.replace(/latest$/, `tag/${TAG}`) }).end();
    checkRestart();
  } else if (path.endsWith(`/releases/download/${TAG}/${name}.sha256`)) {
    response.end(sum);
  } else if (path.endsWith(`/releases/download/${TAG}/${name}`)) {
    downloads += 1;
    response.end(bytes);
  } else {
    response.writeHead(404).end();
  }
});
server.listen(0, "127.0.0.1", () => {
  const { port } = server.address() as AddressInfo;
  const env = { ...process.env, RUST_LOG: "warn,hexu_ui=info", HEXU_UI_GITHUB: `http://127.0.0.1:${port}` };
  const hexu_ui = spawn(program, args, { env, stdio: "inherit", detached: true });
  hexu_ui.on("error", (error) => {
    console.error(`cannot start ${program}: ${error.message}`);
    process.exit(1);
  });
  // A Flatpak restarts in another sandbox, which ends this process.
  hexu_ui.on("exit", (code, signal) => say(`${program} ended: ${signal ?? code}`));
});
setTimeout(() => {
  console.error(`no restart within ${TIMEOUT_MS / 1000} s`);
  process.exit(1);
}, TIMEOUT_MS);
