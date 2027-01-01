#!/usr/bin/env bun
// Links hexu-ui so that a start reads little of the file: the functions that a start runs lie next to each
// other, and so do the small constants, apart from embedded files. A disk reads up to megabytes around
// each place that is needed.
//
// cargo calls this as the linker, from hexu-ui-pgo.ts. It links once for the list of sections, and again
// with a linker script made from that. Environment: HEXU_UI_LINKER, the linker, which has to be LLD or to
// use it, HEXU_UI_NM, and HEXU_UI_START_FUNCTIONS, a file with one function name per line.
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename } from "node:path";

/** Constants of this size or more are embedded files. */
const LARGE = 32 << 10;

type Section = { output: string; name: string; size: number; symbols: number[] };

/** The input sections in what `--print-map` of LLD prints, with the addresses of their symbols. */
export function sectionsOf(map: string): Section[] {
  const sections: Section[] = [];
  let output = "";
  for (const line of map.split("\n")) {
    const parts = line.match(/^ *([0-9a-f]+) +[0-9a-f]+ +([0-9a-f]+) +\d+ ( *)(.*)$/);
    if (!parts) continue;
    const [, address = "", size = "", { length: indent } = "", text = ""] = parts;
    if (indent === 0) output = text;
    else if (indent === 8) {
      const name = text.match(/:\(([^()]+)\)$/)?.[1] ?? "";
      sections.push({ output, name, size: Number.parseInt(size, 16), symbols: [] });
    } else sections.at(-1)?.symbols.push(Number.parseInt(address, 16));
  }
  return sections;
}

/** The addresses of `functions` in what `nm` prints. Functions with equal code can share one. */
export function addressesOf(symbols: string, functions: Set<string>): Set<number> {
  const addresses = new Set<number>();
  for (const line of symbols.split("\n")) {
    const [address = "", , name = ""] = line.split(" ");
    // Optimizing between crates gives private functions a suffix, which the profile does not have.
    if (functions.has(name.replace(/\.llvm\.\d+$/, ""))) addresses.add(Number.parseInt(address, 16));
  }
  return addresses;
}

/** Which sections to put together, by name. */
export function choose(sections: Section[], start: Set<number>): { together: Set<string>; large: Set<string> } {
  const together = new Set<string>();
  const large = new Set<string>();
  for (const { output, name, size, symbols } of sections) {
    // `.text` alone is the name of many sections of C code.
    if (output === ".text" && name !== ".text" && symbols.some((symbol) => start.has(symbol))) {
      together.add(name);
    }
    // The linker joins equal constants of these, so they are large without a large constant.
    const isJoined = /^\.rodata(\.str|\.cst|$)/.test(name);
    if (output === ".rodata" && size >= LARGE && !isJoined) large.add(name);
  }
  return { together, large };
}

export function scriptOf({ together, large }: ReturnType<typeof choose>): string {
  const list = (names: Set<string>) => [...names].map((name) => `    *("${name}")\n`).join("");
  return [
    `SECTIONS {\n  .rodata.large : {\n${list(large)}  }\n} INSERT BEFORE .rodata;\n`,
    `SECTIONS {\n  .text.start : {\n${list(together)}  }\n} INSERT BEFORE .text;\n`,
  ].join("");
}

function run(variable: string, args: string[]): string {
  const program = process.env[variable];
  if (!program) throw new Error(`${variable} names no program`);
  const { exitCode, stdout } = Bun.spawnSync([program, ...args], { stderr: "inherit" });
  if (exitCode !== 0) process.exit(exitCode || 1);
  return stdout.toString();
}

export function isHexuUiOutput(output: string): boolean {
  return /^hexu[-_]ui(-[0-9a-f]+)?$/.test(basename(output));
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const output = args[args.indexOf("-o") + 1] ?? "";
  // Build scripts are linked with this too.
  if (!isHexuUiOutput(output)) {
    process.stdout.write(run("HEXU_UI_LINKER", args));
    process.exit(0);
  }
  const listed = readFileSync(process.env.HEXU_UI_START_FUNCTIONS ?? "", "utf8");
  const functions = new Set(listed.split("\n").filter(Boolean));
  const link = (args: string[]) => sectionsOf(run("HEXU_UI_LINKER", [...args, "-Wl,--print-map"]));
  // zig removes the names of the functions too when it is told to remove debug information.
  const sections = link(args.filter((arg) => !/^(-s|-Wl,(-s|--strip-(all|debug)))$/.test(arg)));
  const start = addressesOf(run("HEXU_UI_NM", ["--defined-only", output]), functions);
  const chosen = choose(sections, start);
  const script = `${output}.ld`;
  writeFileSync(script, scriptOf(chosen));
  const linked = link([...args, `-Wl,-T,${script}`]);
  rmSync(script);

  const size = (sections: Section[]) => sections.reduce((sum, section) => sum + section.size, 0);
  const all = size(sections.filter(({ symbols }) => symbols.some((symbol) => start.has(symbol))));
  const together = size(linked.filter(({ output, name }) => output === ".text.start" && chosen.together.has(name)));
  if (all === 0 || together < all * 0.95) {
    throw new Error(`only ${together} of the ${all} bytes that a start runs are together`);
  }
  console.error(`hexu-ui-link: ${together} bytes of functions for the start are together`);
}
