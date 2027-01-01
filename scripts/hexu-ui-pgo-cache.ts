import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const inputs = ["hexu-ui.profdata", "start.txt", "lib", "bin"];
const manifest = "SHA256SUMS";

function checksums(dir: string): string {
  return inputs.map((name) => {
    const bytes = readFileSync(join(dir, name));
    if (bytes.length === 0) throw new Error(`Empty training input: ${name}`);
    if ((name === "lib" || name === "bin") && !/^[0-9a-f]{16}\n$/.test(bytes.toString())) {
      throw new Error(`Invalid Rust metadata for ${name}`);
    }
    return `${createHash("sha256").update(bytes).digest("hex")}  ${name}\n`;
  }).join("");
}

export function restoreTrainingProfile(cache: string, work: string): boolean {
  try {
    const expected = readFileSync(join(cache, manifest), "utf8");
    if (checksums(cache) !== expected) return false;
    for (const name of inputs) {
      const dest = join(work, name);
      // rustc lists the profile in every target crate's dep-info. Rewriting it invalidates all of them.
      if (existsSync(dest) && readFileSync(dest).equals(readFileSync(join(cache, name)))) continue;
      copyFileSync(join(cache, name), dest);
    }
    return checksums(work) === expected;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
      console.warn(`Could not restore Linux PGO training profile: ${error}`);
    }
    return false;
  }
}

export function saveTrainingProfile(cache: string, work: string): void {
  let staging: string | undefined;
  try {
    mkdirSync(cache, { recursive: true });
    staging = mkdtempSync(join(cache, ".profile-"));
    for (const name of inputs) copyFileSync(join(work, name), join(staging, name));
    writeFileSync(join(staging, manifest), checksums(staging));
    for (const name of [...inputs, manifest]) renameSync(join(staging, name), join(cache, name));
  } catch (error) {
    console.warn(`Could not save Linux PGO training profile: ${error}`);
  } finally {
    if (staging) rmSync(staging, { force: true, recursive: true });
  }
}

/** Cross-release restores also require a measured reference from the verified ELF. */
export function restorePreviousRelease(cache: string, work: string): number | undefined {
  try {
    const reference = Number(readFileSync(join(cache, "start.bytes"), "utf8"));
    if (Number.isSafeInteger(reference) && reference > 0 && restoreTrainingProfile(cache, work)) return reference;
  } catch {
    // Older training profiles have no reference size.
  }
}

export function checkStartupLayout(headers: string, reference?: number): number {
  const size = Number.parseInt(headers.match(/^\s*\d+\s+\.text\.start\s+([0-9a-f]+)\s/m)?.[1] ?? "", 16);
  if (!size) throw new Error("No startup code in .text.start");
  if (reference && size < reference * 0.99) {
    throw new Error(`Startup section shrank from ${reference} to ${size} bytes`);
  }
  return size;
}
