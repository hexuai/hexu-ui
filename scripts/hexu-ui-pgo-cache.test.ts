import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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
    expect(restoreTrainingProfile(cache, restored)).toBe(false);
    saveTrainingProfile(cache, original);
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
    expect(readFileSync(join(restored, "hexu-ui.profdata"))).toEqual(Buffer.from([0, 1, 255]));
    expect(readFileSync(join(restored, "start.txt"), "utf8")).toBe("first_frame\n");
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
