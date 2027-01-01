import { afterEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import type { PluginServerContext, PluginSessionOpenRequest } from "@getpaseo/plugin/server";
import type { MemoryEntry } from "../shared/contracts";
import contribute from "../index.server";
import { buildManagerStatus, UiBridge } from "./actions";
import { buildManagerAgentTools } from "./agent-tools";
import {
  buildMemorySummaryFromBackend,
  JsonMemoryBackend,
  MEMORY_BACKEND_ENV,
  MemoryBackendRegistry,
  normalizeMemoryKey,
  PluginMemoryBackend,
  resolveMemoryBackend,
  scoreMemoryEntry,
  type MemoryBackend,
  type MemoryForgetResult,
  type MemoryListInput,
  type MemoryListResult,
  type MemoryRecallInput,
  type MemoryRecallResult,
  type MemoryRememberInput,
  type MemoryRememberResult,
} from "./memory";
import type { PluginRpcCaller } from "./plugin-summaries";
import { ManagerStore } from "./store";

const tempDirs: string[] = [];

function makeTempDir(prefix = "paseo-manager-memory-test-"): string {
  const dir = mkdtempSync(path.join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  while (tempDirs.length > 0) {
    rmSync(tempDirs.pop()!, { recursive: true, force: true });
  }
  delete process.env[MEMORY_BACKEND_ENV];
});

class InMemoryBackend implements MemoryBackend {
  readonly id: string;
  readonly label: string;
  private readonly entries = new Map<string, MemoryEntry>();
  private revision = 0;
  disposed = false;

  constructor(
    id = "in-memory",
    private readonly customSummary?: (limit: number) => Promise<string[]>,
  ) {
    this.id = id;
    this.label = `In-Memory (${id})`;
  }

  getRevision(): number {
    return this.revision;
  }

  async count(): Promise<number> {
    return this.entries.size;
  }

  async remember(
    input: MemoryRememberInput,
    now: () => string = () => new Date().toISOString(),
  ): Promise<MemoryRememberResult> {
    const key = normalizeMemoryKey(input.key);
    const ts = now();
    const existing = this.entries.get(key);
    const entry: MemoryEntry = {
      key,
      value: input.value.trim(),
      category: input.category ?? "preference",
      tags: [...(input.tags ?? [])],
      ...(input.source ? { source: input.source } : {}),
      createdAt: existing?.createdAt ?? ts,
      updatedAt: ts,
    };
    this.entries.set(key, entry);
    this.revision += 1;
    return { entry, totalCount: this.entries.size, evictedKeys: [] };
  }

  async recall(input: MemoryRecallInput): Promise<MemoryRecallResult> {
    const matches = [...this.entries.values()]
      .map((entry) => ({ entry, score: scoreMemoryEntry(entry, input) }))
      .filter((m) => m.score > 0)
      .sort((a, b) => b.score - a.score)
      .slice(0, input.limit ?? 10);
    return { matches, totalCount: this.entries.size };
  }

  async list(input: MemoryListInput = {}): Promise<MemoryListResult> {
    const all = [...this.entries.values()].sort((a, b) =>
      b.updatedAt.localeCompare(a.updatedAt),
    );
    const filtered = input.category
      ? all.filter((e) => e.category === input.category)
      : all;
    return {
      entries: filtered.slice(0, input.limit ?? 50),
      totalCount: all.length,
    };
  }

  async forget(rawKey: string): Promise<MemoryForgetResult> {
    const key = normalizeMemoryKey(rawKey);
    const removed = this.entries.delete(key);
    if (removed) this.revision += 1;
    return { removed, key, totalCount: this.entries.size };
  }

  buildSummary = undefined as MemoryBackend["buildSummary"];

  dispose(): void {
    this.disposed = true;
  }

  enableCustomSummary(): void {
    if (this.customSummary) {
      this.buildSummary = (limit = 12) => this.customSummary!(limit);
    }
  }
}

describe("Pluggable Manager memory backends", () => {
  test("custom MemoryBackend works end-to-end across store, status, tools, RPCs, and agent.open.before", async () => {
    const dir = makeTempDir();
    const custom = new InMemoryBackend("custom-mem");

    const rpcHandlers = new Map<string, (input: unknown, ctx: unknown) => Promise<unknown>>();
    let openHook:
      | ((args: { request: PluginSessionOpenRequest }) => Promise<PluginSessionOpenRequest | undefined>)
      | null = null;

    const fakeServer = {
      dataDir: dir,
      host: { id: "host-1", label: "local" },
      paseo: {},
      handle(contract: { name: string }, handler: (input: unknown, ctx: unknown) => Promise<unknown>) {
        rpcHandlers.set(contract.name, handler);
      },
      addHook(
        name: string,
        handler: (args: { request: PluginSessionOpenRequest }) => Promise<PluginSessionOpenRequest | undefined>,
      ) {
        if (name === "agent.open.before") openHook = handler;
        return () => {
          openHook = null;
        };
      },
    } as unknown as PluginServerContext;

    const cleanup = contribute(fakeServer, { memory: custom });

    // RPC: remember
    const remembered = (await rpcHandlers.get("manager.memory.remember")!(
      { key: "open-requests", value: "Track pluggable memory refactor", category: "workflow", tags: ["manager"] },
      { paseo: {} },
    )) as MemoryRememberResult;
    expect(remembered.entry.key).toBe("open-requests");
    expect(remembered.totalCount).toBe(1);

    // RPC: status reports backend ID, count, and revision
    const status = (await rpcHandlers.get("manager.status")!({}, { paseo: {} })) as {
      memoryCount: number;
      memoryRevision: number;
      memoryBackend?: string;
    };
    expect(status.memoryCount).toBe(1);
    expect(status.memoryRevision).toBe(1);
    expect(status.memoryBackend).toBe("custom-mem");

    // RPC: recall & list
    const recalled = (await rpcHandlers.get("manager.memory.recall")!(
      { query: "pluggable" },
      { paseo: {} },
    )) as MemoryRecallResult;
    expect(recalled.matches).toHaveLength(1);
    expect(recalled.matches[0].entry.key).toBe("open-requests");

    const listed = (await rpcHandlers.get("manager.memory.list")!({}, { paseo: {} })) as MemoryListResult;
    expect(listed.entries).toHaveLength(1);

    // agent.open.before injects summary from custom backend and wires tools to it
    expect(openHook).not.toBeNull();
    const modified = await openHook!({
      request: {
        purpose: "interactive",
        agentId: "mgr-1",
        labels: { role: "paseo-manager" },
        metadata: {},
        capabilities: { appendSystemPrompt: true, tools: true },
        appendSystemPrompt: [],
        tools: [],
      } as unknown as PluginSessionOpenRequest,
    });
    expect(modified?.appendSystemPrompt.join("\n")).toContain("Track pluggable memory refactor");

    const forgetTool = modified?.tools.find((t) => t.name === "manager_memory_forget");
    expect(forgetTool).toBeDefined();

    // Dry-run does not delete
    const dryRes = await forgetTool!.execute({ key: "open-requests", dryRun: true }, {} as never);
    expect((dryRes.structuredContent as { removed: boolean; dryRun: boolean }).removed).toBe(false);
    expect(await custom.count()).toBe(1);

    // Confirmed delete removes from custom backend
    const delRes = await forgetTool!.execute({ key: "open-requests", confirm: true }, {} as never);
    expect((delRes.structuredContent as { removed: boolean; totalCount: number }).removed).toBe(true);
    expect(await custom.count()).toBe(0);

    cleanup();
    expect(custom.disposed).toBe(true);
  });

  test("buildManagerAgentTools supports an explicit memory backend override", async () => {
    const dir = makeTempDir();
    const store = new ManagerStore(dir);
    const bridge = new UiBridge();
    const override = new InMemoryBackend("override");

    const tools = buildManagerAgentTools({
      host: { id: "h", label: "local" },
      store,
      bridge,
      memory: override,
    });

    const rememberTool = tools.find((t) => t.name === "manager_memory_remember")!;
    const listTool = tools.find((t) => t.name === "manager_memory_list")!;

    await rememberTool.execute({ key: "editor", value: "neovim", category: "preference" }, {} as never);
    expect(await override.count()).toBe(1);
    expect(await store.memoryCount()).toBe(0);

    const listed = await listTool.execute({}, {} as never);
    expect((listed.structuredContent as MemoryListResult).entries[0].key).toBe("editor");

    const status = await buildManagerStatus(store, bridge, override);
    expect(status.memoryBackend).toBe("override");
    expect(status.memoryCount).toBe(1);
  });

  test("buildMemorySummaryFromBackend falls back to formatMemorySummary and honors custom buildSummary", async () => {
    const fallbackBackend = new InMemoryBackend("fallback");
    await fallbackBackend.remember(
      { key: "open-requests", value: "Ship memory plugin API", category: "workflow" },
      () => "2026-01-01T10:00:00.000Z",
    );
    await fallbackBackend.remember(
      { key: "theme", value: "midnight", category: "preference" },
      () => "2026-01-02T10:00:00.000Z",
    );

    const fallbackLines = await buildMemorySummaryFromBackend(fallbackBackend, 12);
    expect(fallbackLines).toHaveLength(2);
    expect(fallbackLines[0]).toContain("open-requests");
    expect(fallbackLines[1]).toContain("theme");

    const customSummaryBackend = new InMemoryBackend("custom-summary", async (limit) => [
      `- custom summary (limit=${limit})`,
    ]);
    customSummaryBackend.enableCustomSummary();
    const customLines = await buildMemorySummaryFromBackend(customSummaryBackend, 5);
    expect(customLines).toEqual(["- custom summary (limit=5)"]);
  });

  test("MemoryBackendRegistry resolves default json, custom factories, env var, and plugin:<id>", () => {
    const dir = makeTempDir();
    const registry = new MemoryBackendRegistry();

    const defaultBackend = resolveMemoryBackend({ dataDir: dir, registry });
    expect(defaultBackend).toBeInstanceOf(JsonMemoryBackend);
    expect(defaultBackend.id).toBe("json");

    registry.register("sqlite-mock", () => new InMemoryBackend("sqlite-mock"));
    expect(registry.has("sqlite-mock")).toBe(true);
    expect(registry.list()).toEqual(["json", "sqlite-mock"]);

    process.env[MEMORY_BACKEND_ENV] = "sqlite-mock";
    const fromEnv = resolveMemoryBackend({ dataDir: dir, registry });
    expect(fromEnv.id).toBe("sqlite-mock");

    const caller: PluginRpcCaller = async () => ({ entries: [], totalCount: 0 });
    const pluginBackend = resolveMemoryBackend({
      dataDir: dir,
      backend: "plugin:paseo-mem0",
      rpcCaller: caller,
      registry,
    });
    expect(pluginBackend).toBeInstanceOf(PluginMemoryBackend);
    expect(pluginBackend.id).toBe("plugin:paseo-mem0");

    expect(() =>
      resolveMemoryBackend({ dataDir: dir, backend: "nonexistent", registry }),
    ).toThrow(/Unknown Manager memory backend "nonexistent"/);

    expect(() =>
      resolveMemoryBackend({ dataDir: dir, backend: "plugin:no-caller", registry }),
    ).toThrow(/requires plugin RPC support/);
  });

  test("PluginMemoryBackend delegates RPCs, validates payloads, falls back on optional RPCs, and enforces timeouts", async () => {
    const calls: Array<{ pluginId: string; method: string; input: Record<string, unknown> }> = [];
    const backing = new InMemoryBackend("remote");
    let supportCount = false;
    let supportSummary = false;

    const caller: PluginRpcCaller = async (pluginId, method, input) => {
      calls.push({ pluginId, method, input });
      if (method === "memory.remember") {
        const res = await backing.remember(input as unknown as MemoryRememberInput);
        return { ...res, revision: 10 };
      }
      if (method === "memory.recall") {
        return backing.recall(input as unknown as MemoryRecallInput);
      }
      if (method === "memory.list") {
        return backing.list(input as unknown as MemoryListInput);
      }
      if (method === "memory.forget") {
        return backing.forget(String(input.key));
      }
      if (method === "memory.count") {
        if (!supportCount) throw new Error("RPC not found");
        return { totalCount: await backing.count(), revision: 42 };
      }
      if (method === "memory.summary") {
        if (!supportSummary) throw new Error("RPC not found");
        return { lines: ["- remote summary line"] };
      }
      throw new Error(`Unexpected method ${method}`);
    };

    const backend = new PluginMemoryBackend("paseo-mem0", caller, { timeoutMs: 500 });
    expect(backend.id).toBe("plugin:paseo-mem0");

    const saved = await backend.remember({
      key: "build_host",
      value: "Use sortie for cargo builds",
      category: "workflow",
      tags: ["sortie"],
    });
    expect(saved.entry.key).toBe("build_host");
    expect(backend.getRevision()).toBe(10);

    // Optional count falls back to list({ limit: 1 })
    expect(await backend.count()).toBe(1);
    expect(calls.some((c) => c.method === "memory.list")).toBe(true);

    // When memory.count is supported, it uses it and syncs revision
    supportCount = true;
    expect(await backend.count()).toBe(1);
    expect(backend.getRevision()).toBe(42);

    // Optional summary falls back to formatMemorySummary
    const fallbackSummary = await backend.buildSummary(12);
    expect(fallbackSummary).toHaveLength(1);
    expect(fallbackSummary[0]).toContain("build_host");

    // When memory.summary is supported, it returns remote lines
    supportSummary = true;
    expect(await backend.buildSummary(12)).toEqual(["- remote summary line"]);

    // Recall & forget
    const recalled = await backend.recall({ query: "sortie" });
    expect(recalled.matches).toHaveLength(1);

    const forgot = await backend.forget("build_host");
    expect(forgot.removed).toBe(true);
    expect(backend.getRevision()).toBe(43);

    // Rejects malformed payload from plugin
    const badBackend = new PluginMemoryBackend(
      "bad-plugin",
      async () => ({ bad: true }),
    );
    await expect(badBackend.list()).rejects.toThrow();

    // Enforces timeout
    const slowBackend = new PluginMemoryBackend(
      "slow-plugin",
      (_pluginId, _method, _input, signal) =>
        new Promise((_resolve, reject) => {
          signal.addEventListener("abort", () => reject(new Error("aborted")));
        }),
      { timeoutMs: 200 },
    );
    await expect(slowBackend.list()).rejects.toThrow(/timed out/);
  });
});

describe("Manager data from the paseo-manager plugin", () => {
  const startAndStop = (dataDir: string) =>
    contribute({ dataDir, paseo: {}, handle() {}, addHook: () => () => {} } as unknown as PluginServerContext)();

  test("keeps the saved memories and never overwrites newer ones", async () => {
    const root = makeTempDir();
    const dataDir = path.join(root, "manager");
    await new JsonMemoryBackend(path.join(root, "paseo-manager")).remember({ key: "editor", value: "helix" });

    startAndStop(dataDir);
    const migrated = new JsonMemoryBackend(dataDir);
    expect((await migrated.list()).entries.map((entry) => entry.value)).toEqual(["helix"]);

    await migrated.remember({ key: "editor", value: "zed" });
    startAndStop(dataDir);
    expect((await new JsonMemoryBackend(dataDir).list()).entries.map((entry) => entry.value)).toEqual(["zed"]);
  });
});
