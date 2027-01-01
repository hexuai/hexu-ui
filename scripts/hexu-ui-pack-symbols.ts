#!/usr/bin/env bun
// Packs demangled function symbols from a Linux ELF binary into a zstd-compressed `.hexu_ui_sym`
// section (non-ALLOC, zero startup RAM) and strips uncompressed `.symtab`/`.strtab`.
//
// `crash.rs` and `crash/signals.rs` decode `.hexu_ui_sym` lazily via `ruzstd` when writing a crash
// log, keeping readable crash backtraces while cutting ~14-15 MB from the binary on disk.
//
// usage: bun scripts/hexu-ui-pack-symbols.ts <elf-binary>
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [binary] = Bun.argv.slice(2);
if (!binary) {
  console.error("usage: bun scripts/hexu-ui-pack-symbols.ts <elf-binary>");
  process.exit(2);
}

function which(...candidates: string[]): string {
  for (const name of candidates) {
    const found = Bun.which(name);
    if (found) return found;
  }
  throw new Error(`missing required tool (tried: ${candidates.join(", ")})`);
}

function writeUvarint(buf: Uint8Array, pos: number, value: bigint): number {
  let v = value;
  let i = pos;
  while (true) {
    let byte = Number(v & 0x7fn);
    v >>= 7n;
    if (v !== 0n) byte |= 0x80;
    buf[i++] = byte;
    if (v === 0n) return i;
  }
}

const nm = which("llvm-nm", "nm");
const objcopy = which("llvm-objcopy", "objcopy");
const strip = which("llvm-strip", "strip");
const zstd = which("zstd");

const beforeBytes = statSync(binary).size;
const nmOut = Bun.spawnSync([nm, "-C", "--defined-only", "-n", "-S", binary], {
  stdout: "pipe",
  stderr: "inherit",
});
if (nmOut.exitCode !== 0) process.exit(nmOut.exitCode || 1);

const encoder = new TextEncoder();
const entries: Array<{ addr: bigint; size: bigint; name: Uint8Array }> = [];
let prevAddr = -1n;
let totalNameBytes = 0;

for (const line of nmOut.stdout.toString().split("\n")) {
  const match = line.match(/^([0-9a-fA-F]+)\s+([0-9a-fA-F]+)\s+([tTwW])\s+(.+)$/);
  if (!match) continue;
  const addr = BigInt(`0x${match[1]}`);
  const size = BigInt(`0x${match[2]}`);
  const name = encoder.encode(match[4]!);
  if (addr === prevAddr) continue;
  prevAddr = addr;
  entries.push({ addr, size, name });
  totalNameBytes += name.length;
}

if (entries.length === 0) {
  throw new Error(`no function symbols found in ${binary}`);
}

const raw = new Uint8Array(12 + entries.length * 30 + totalNameBytes);
raw.set(encoder.encode("TPSYM1\0\0"), 0);
new DataView(raw.buffer).setUint32(8, entries.length, true);

let pos = 12;
let cursor = 0n;
for (const entry of entries) {
  pos = writeUvarint(raw, pos, entry.addr - cursor);
  cursor = entry.addr;
  pos = writeUvarint(raw, pos, entry.size);
  pos = writeUvarint(raw, pos, BigInt(entry.name.length));
  raw.set(entry.name, pos);
  pos += entry.name.length;
}
const payload = raw.subarray(0, pos);

const dir = mkdtempSync(join(tmpdir(), "hexu-ui-pack-sym-"));
try {
  const rawPath = join(dir, "hexu_ui_sym.bin");
  const zstPath = join(dir, "hexu_ui_sym.zst");
  writeFileSync(rawPath, payload);
  const zstdOut = Bun.spawnSync([zstd, "-19", "-q", "-f", rawPath, "-o", zstPath], {
    stderr: "inherit",
  });
  if (zstdOut.exitCode !== 0) process.exit(zstdOut.exitCode || 1);
  const zstSize = readFileSync(zstPath).length;

  const stripOut = Bun.spawnSync([strip, "--strip-unneeded", binary], { stderr: "inherit" });
  if (stripOut.exitCode !== 0) process.exit(stripOut.exitCode || 1);

  const copyOut = Bun.spawnSync([objcopy, "--add-section", `.hexu_ui_sym=${zstPath}`, binary], {
    stderr: "inherit",
  });
  if (copyOut.exitCode !== 0) process.exit(copyOut.exitCode || 1);

  const afterBytes = statSync(binary).size;
  console.log(
    `hexu-ui-pack-symbols: ${entries.length} funcs, raw=${payload.length} B, zstd=${zstSize} B, binary ${beforeBytes} -> ${afterBytes} B (saved ${beforeBytes - afterBytes} B)`,
  );
} finally {
  rmSync(dir, { recursive: true, force: true });
}
