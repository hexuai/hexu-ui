import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { expect, test } from "bun:test";
import { UiBridge } from "./actions";
import { buildManagerAgentTools } from "./agent-tools";
import { ManagerStore } from "./store";

const root = resolve(import.meta.dir, "../../..");

test("every website coverage decision names real Manager calls", () => {
  const doc = readFileSync(join(root, "docs/reference/manager-website-parity.md"), "utf8");
  const rows = [...doc.matchAll(/^\| ([^|]+?) \| ([^|]+?) \|$/gm)].slice(1).filter((row) => row[1] !== "---");
  expect(rows.length).toBeGreaterThan(30);
  const decisions = new Map(rows.map((row) => [row[1], row[2]!]));
  expect(decisions.size).toBe(rows.length);

  const dir = mkdtempSync(join(tmpdir(), "manager-parity-"));
  try {
    const tools = new Map(buildManagerAgentTools({
      host: { id: "test", label: "Test" },
      store: new ManagerStore(dir),
      bridge: new UiBridge(),
    }).map((tool) => [tool.name, tool]));
    for (const [, feature, mapping] of rows) {
      const alias = mapping!.match(/^See \*\*(.+)\*\*\.$/)?.[1];
      if (alias) {
        const target = decisions.get(alias);
        expect(target, feature).toBeDefined();
        expect(target, feature).not.toStartWith("See **");
        continue;
      }
      const calls = [...mapping!.matchAll(/`(manager_\w+)(?: (\{[^\x60]+\}))?`/g)];
      expect(calls.length > 0 || mapping!.startsWith("Excluded. "), feature).toBe(true);
      for (const [, name, args] of calls) {
        const tool = tools.get(name!);
        expect(tool, feature).toBeDefined();
        if (args) expect(tool!.input.safeParse(JSON.parse(args)).success, feature + " " + args).toBe(true);
      }
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
