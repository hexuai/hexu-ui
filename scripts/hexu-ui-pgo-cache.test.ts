import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { restoreTrainingProfile, saveTrainingProfile } from "./hexu-ui-pgo-cache.ts";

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
    const profile = join(restored, "hexu-ui.profdata");
    utimesSync(profile, 1, 1);
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
    expect(statSync(profile).mtimeMs).toBe(1000);
    writeFileSync(profile, "stale");
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
    expect(readFileSync(profile)).toEqual(Buffer.from([0, 1, 255]));
    writeFileSync(join(cache, "start.txt"), "damaged");
    expect(restoreTrainingProfile(cache, restored)).toBe(false);
    rmSync(join(cache, "hexu-ui.profdata"));
    expect(restoreTrainingProfile(cache, restored)).toBe(false);
    saveTrainingProfile(cache, original);
    expect(restoreTrainingProfile(cache, restored)).toBe(true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
