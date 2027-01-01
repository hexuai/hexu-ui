#!/usr/bin/env bun
// Builds the release of hexu-ui for what it runs most. A first build counts what runs in the session of
// hexu-ui-session.ts and the scenes of `--bench-digest`, and the second is optimized with these counts.
// On Linux, hexu-ui-link.ts also puts what a start runs together in the file.
// Needs what hexu-ui-session.ts needs, and `llvm-profdata` with the LLVM version of rustc, from
// `rustup component add llvm-tools` or the system.
// usage: hexu-ui-pgo.ts <target folder>. The result is <target folder>/release/hexu-ui.
import { $ } from "bun";
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { checkStartupLayout, restorePreviousRelease, restoreTrainingProfile, saveTrainingProfile } from "./hexu-ui-pgo-cache.ts";

const [folder] = Bun.argv.slice(2);
if (!folder) {
  console.error("usage: hexu-ui-pgo.ts <target folder>");
  process.exit(2);
}
const target = resolve(folder);
const cargo = process.env.CARGO ?? "cargo";
$.cwd(join(import.meta.dir, ".."));

const version = await $`rustc -vV`.text();
const field = (name: string) => version.match(new RegExp(`^${name}: (.*)$`, "m"))?.[1] ?? "";
const host = field("host");
const sysroot = (await $`rustc --print sysroot`.text()).trim();
const bundled = join(sysroot, "lib/rustlib", host, "bin/llvm-profdata");
const profdata = existsSync(bundled) ? bundled : Bun.which("llvm-profdata");
if (!profdata) throw new Error("llvm-profdata is missing: run `rustup component add llvm-tools`");
const [major] = field("LLVM version").split(".");
if (!(await $`${profdata} --version`.text()).includes(`version ${major}.`)) {
  throw new Error(`${profdata} is not from LLVM ${major}, which rustc uses`);
}

const work = join(target, "pgo");
const [raw, home, profile, startRaw] = ["raw", "home", "hexu-ui.profdata", "start"].map((name) =>
  join(work, name),
);
const startFunctions = join(work, "start.txt");
mkdirSync(work, { recursive: true });

// With `--target`, the flags stay away from build scripts and macros.
const build = (flags: string[], env: Record<string, string> = {}) =>
  $`${cargo} build --release --locked --target ${host} --bin hexu-ui`.env({
    ...process.env,
    CARGO_TARGET_DIR: target,
    CARGO_ENCODED_RUSTFLAGS: flags.join("\x1f"),
    HEXU_UI_PGO_BENCH: "",
    ...(trainingCache ? {
      RUSTC_WORKSPACE_WRAPPER: join(import.meta.dir, "pgo-rustc.sh"),
      HEXU_UI_PGO_NAMESPACE: work,
    } : {}),
    ...env,
  });
const built = join(target, host, "release/hexu-ui");

// As a feature, `bench` would give all functions other names than in the second build. `HEXU_UI_PGO_BENCH`
// enables `cfg(feature = "bench")` in build.rs for both the lib and bin targets without changing Cargo's
// crate metadata hash. The linker of the system, because `zig cc` refuses the options for counting.
const linkerVariable = `CARGO_TARGET_${host.toUpperCase().replaceAll("-", "_")}_LINKER`;
const linux = process.platform === "linux";
const trainingCache = linux ? process.env.HEXU_UI_PGO_PROFILE_CACHE : undefined;
async function train() {
  rmSync(work, { recursive: true, force: true });
  for (const dir of [raw, home, startRaw]) mkdirSync(dir, { recursive: true });
  const started = performance.now();
  await build([`-Cprofile-generate=${raw}`], { [linkerVariable]: "cc", HEXU_UI_PGO_BENCH: "1" });
  await $`${process.execPath} ${join(import.meta.dir, "hexu-ui-session.ts")} ${built}`.quiet();
  await $`${built} --bench-digest`.quiet().env({
    PATH: process.env.PATH ?? "",
    HOME: home,
    HEXU_HOME: join(home, "hexu"),
    XDG_CONFIG_HOME: join(home, "config"),
    XDG_STATE_HOME: join(home, "state"),
    XDG_CACHE_HOME: join(home, "cache"),
    XDG_DATA_HOME: join(home, "data"),
  });
  await $`${profdata} merge -o ${profile} ${raw}`;
  if (linux) await startLinking();
  if (trainingCache) saveTrainingProfile(trainingCache, work);
  console.log(`PGO instrumentation and training: ${((performance.now() - started) / 1000).toFixed(1)}s`);
}
const linking = linux ? {
  [linkerVariable]: join(import.meta.dir, "hexu-ui-link.ts"),
  HEXU_UI_LINKER: process.env[linkerVariable] ?? "cc",
  HEXU_UI_NM: existsSync(bundled) ? join(bundled, "../llvm-nm") : "nm",
  HEXU_UI_START_FUNCTIONS: startFunctions,
} : {};
async function optimize(reference?: number) {
  await build(
    [
      `-Cprofile-use=${profile}`,
      "-Cllvm-args=-pgo-warn-missing-function=false",
      // Keep `.symtab` through `zig cc` linking on Linux (`-Wl,--strip-debug` makes `zig cc` strip
      // function symbols too); `hexu-ui-pack-symbols.ts` packs `.hexu_ui_sym` and then strips the binary.
      ...(process.platform === "linux" ? ["-Cstrip=none"] : []),
    ],
    linking,
  );
  if (process.platform === "linux" && !Buffer.from(await Bun.file(built).arrayBuffer()).includes(".text.start\0")) {
    throw new Error("hexu-ui-link.ts did not link hexu-ui");
  }
  if (trainingCache) {
    const bytes = checkStartupLayout(await $`objdump -h ${built}`.quiet().text(), reference);
    console.log(`Linux PGO startup section: ${bytes} bytes`);
    if (reference) saveTrainingProfile(trainingCache, work);
    try {
      writeFileSync(join(trainingCache, "start.bytes"), String(reference ?? bytes));
    } catch (error) {
      console.warn(`Could not save Linux PGO layout: ${error}`);
    }
  }
}

const previous = process.env.HEXU_UI_PGO_PREVIOUS;
let reference: number | undefined;
if (trainingCache && !process.env.HEXU_UI_REFRESH_PGO && restoreTrainingProfile(trainingCache, work)) {
  console.log("Restored Linux PGO training profile and startup function list");
} else if (trainingCache && previous && (reference = restorePreviousRelease(previous, work))) {
  console.log(`Reusing release training with a ${reference}-byte startup section`);
} else {
  await train();
}
try {
  await optimize(reference);
} catch (error) {
  if (!reference) throw error;
  console.warn(`Previous release profile rejected, retraining: ${error}`);
  await train();
  await optimize();
}
// A fresh Cargo target may already be stripped and carry the packed crash symbols.
if (linux && !/\s\.hexu_ui_sym\s/.test(await $`objdump -h ${built}`.quiet().text())) {
  await $`${process.execPath} ${join(import.meta.dir, "hexu-ui-pack-symbols.ts")} ${built}`;
}

mkdirSync(join(target, "release"), { recursive: true });
cpSync(built, join(target, "release/hexu-ui"));

/** Records which functions starts run, and gives the environment with which hexu-ui-link.ts puts them together. */
async function startLinking(): Promise<void> {
  const LLVM_PROFILE_FILE = join(startRaw, "%p-%m.profraw");
  // A window that shows agents and a conversation.
  const session = join(import.meta.dir, "hexu-ui-session.ts");
  await $`${process.execPath} ${session} ${built} warm=2`.quiet().env({ ...process.env, LLVM_PROFILE_FILE });
  // The first and the second start of a new user, as the second one uses what the first one kept.
  for (const display of ["x11", "wayland"]) {
    const root = join(work, `home-${display}`);
    mkdirSync(root, { recursive: true, mode: 0o700 });
    const env = {
      PATH: process.env.PATH ?? "",
      HOME: root,
      XDG_RUNTIME_DIR: root,
      LLVM_PROFILE_FILE,
      DBUS_SESSION_BUS_ADDRESS: "unix:path=/nonexistent",
    };
    const twice = 'for i in 1 2; do "$0" --bench-startup-json --url ws://127.0.0.1:9/ws || exit; done';
    if (display === "x11") await $`xvfb-run -a sh -c ${twice} ${built}`.quiet().env(env);
    else {
      const socket = "hexu-ui-pgo";
      const weston = Bun.spawn(["weston", "--backend=headless", `--socket=${socket}`], { env, stdout: "ignore", stderr: "ignore" });
      try {
        for (let waited = 0; !existsSync(join(root, socket)); waited += 50) {
          if (weston.exitCode !== null || waited > 20_000) throw new Error("Weston did not start");
          await Bun.sleep(50);
        }
        await $`sh -c ${twice} ${built}`.quiet().env({ ...env, WAYLAND_DISPLAY: socket });
      } finally {
        weston.kill();
        await weston.exited;
      }
    }
  }
  const merged = join(work, "start.profdata");
  await $`${profdata} merge -o ${merged} ${startRaw}`;
  // A private function has its file in front of its name.
  const functions = (await $`${profdata} show --covered ${merged}`.quiet().text())
    .split("\n")
    .filter(Boolean)
    .map((line) => line.replace(/^.*;/, ""));
  if (functions.length === 0) throw new Error("the profile of the starts names no functions");
  writeFileSync(startFunctions, functions.join("\n"));
}
