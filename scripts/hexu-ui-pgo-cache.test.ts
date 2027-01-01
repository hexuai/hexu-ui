import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { checkStartupLayout, restorePreviousRelease, restoreTrainingProfile, saveTrainingProfile } from "./hexu-ui-pgo-cache.ts";

test("reuses intact training inputs and rejects a corrupted or incomplete snapshot", () => {
  const root = mkdtempSync(join(tmpdir(), "hexu-pgo-cache-"));
  try {
    const original = join(root, "original");
    const cache = join(root, "cache");
    const restored = join(root, "restored");
    mkdirSync(original);
    mkdirSync(restored);
    writeFileSync(join(original, "hexu-ui.profdata"), Buffer.from([0, 1, 255]));
    writeFileSync(join(original, "start.txt"), "first_frame\n");
    for (const name of ["lib", "bin"]) writeFileSync(join(original, name), "917a0b9743ed6508\n");
    expect(restoreTrainingProfile(cache, restored)).toBe(false);
    saveTrainingProfile(cache, original);
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
    expect(readFileSync(join(restored, "hexu-ui.profdata"))).toEqual(Buffer.from([0, 1, 255]));
    expect(readFileSync(join(restored, "start.txt"), "utf8")).toBe("first_frame\n");
    const profile = join(restored, "hexu-ui.profdata");
    utimesSync(profile, 1, 1);
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
    expect(statSync(profile).mtimeMs).toBe(1000);
    writeFileSync(profile, "stale");
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
    expect(readFileSync(profile)).toEqual(Buffer.from([0, 1, 255]));
    expect(restorePreviousRelease(cache, restored)).toBeUndefined();
    writeFileSync(join(cache, "start.bytes"), "NaN");
    expect(restorePreviousRelease(cache, restored)).toBeUndefined();
    writeFileSync(join(cache, "start.bytes"), "9022356");
    expect(restorePreviousRelease(cache, restored)).toBe(9022356);
    writeFileSync(join(cache, "start.txt"), "damaged");
    expect(restorePreviousRelease(cache, restored)).toBeUndefined();
    expect(restoreTrainingProfile(cache, restored)).toBe(false);
    rmSync(join(cache, "hexu-ui.profdata"));
    expect(restoreTrainingProfile(cache, restored)).toBe(false);
    saveTrainingProfile(cache, original);
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("compare all startup bytes with the original release even if most matched functions are grouped", () => {
  const headers = (bytes: number) => ` 15 .text.start    ${bytes.toString(16)}  0000000000430000`;
  expect(checkStartupLayout(headers(8994455), 9022356)).toBe(8994455);
  expect(() => checkStartupLayout(headers(12135), 8994455)).toThrow("shrank");
  expect(() => checkStartupLayout(" 15 .text  1234  0")).toThrow("No startup code");
});

test("the PGO wrapper records and restores only the UI crate metadata", () => {
  const root = mkdtempSync(join(tmpdir(), "hexu-rustc-"));
  const invoke = (name: string, id: string) => {
    const result = Bun.spawnSync([
      "bash", join(import.meta.dir, "pgo-rustc.sh"), "echo", "--crate-name", name, "--crate-type", "lib",
      "-C", `metadata=${id}`, "-C", "extra-filename=-test",
    ], { env: { ...process.env, HEXU_UI_PGO_NAMESPACE: root } });
    expect(result.exitCode).toBe(0);
    return result.stdout.toString();
  };
  try {
    const fresh = invoke("hexu_ui", "917a0b9743ed6508");
    expect(invoke("hexu_ui", "1111111111111111")).toBe(fresh);
    expect(fresh).toContain("metadata=917a0b9743ed6508 -C extra-filename=-test");
    expect(invoke("other", "2222222222222222")).toContain("metadata=2222222222222222");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
