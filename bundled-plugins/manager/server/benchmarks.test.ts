import { afterEach, describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { UiBridge } from "./actions";
import { buildManagerAgentTools, buildManagerSystemPrompt } from "./agent-tools";
import {
  BENCHMARKS_FILE,
  canonicalizeBenchmark,
  loadOrRefreshBenchmarks,
  normalizeModelKey,
  parseModelsDevJson,
  queryModelBenchmarks,
  resetBenchmarkCooldowns,
} from "./benchmarks";
import type { PaseoApi } from "./context";
import { ManagerStore } from "./store";

const tempDirs: string[] = [];

function makeTempDir(): string {
  const dir = mkdtempSync(path.join(tmpdir(), "mgr-bench-"));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  resetBenchmarkCooldowns();
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

function fakePaseo(
  providers: Array<{ provider: string; models: Array<{ id: string; label?: string; isSelectable?: boolean }> }>,
): PaseoApi {
  return {
    providers: {
      async listAvailable() {
        return {
          providers: providers.map((p) => ({ provider: p.provider, available: true })),
        };
      },
      async listModels(providerId: string) {
        const match = providers.find((p) => p.provider === providerId);
        return { models: match?.models ?? [] };
      },
    },
  } as unknown as PaseoApi;
}

describe("manager model benchmarks", () => {
  test("normalizes aliases and keeps benchmark versions strictly separate", () => {
    expect(normalizeModelKey("google/gemini-4-helium[1m]")).toBe("gemini-helium");
    expect(normalizeModelKey("anthropic/claude-opus-4-5-20251101")).toBe("claude-opus-4-5");
    expect(canonicalizeBenchmark("Terminal-Bench 4.1")).toEqual({
      name: "Terminal-Bench",
      version: "4.1",
    });
    expect(canonicalizeBenchmark("Terminal-Bench", "4.0")).toEqual({
      name: "Terminal-Bench",
      version: "4.0",
    });
    expect(canonicalizeBenchmark("GDPval-AA", "v2")).toEqual({
      name: "GDPval-AA",
      version: "2",
    });
    expect(canonicalizeBenchmark("GDPval-AA", "2.1")).toEqual({
      name: "GDPval-AA",
      version: "2.1",
    });
  });

  test("rejects malformed and oversized downloads and preserves last good cache", async () => {
    const dir = makeTempDir();
    const goodPayload = JSON.stringify({
      "google/gemini-helium": {
        id: "google/gemini-helium",
        name: "Gemini Helium",
        benchmarks: [
          {
            name: "Terminal-Bench",
            version: "4.1",
            score: 62.5,
            metric: "resolution rate",
            harness: "Codex",
            variant: "max effort",
            source: "https://models.dev/models.json",
            date: "2026-12-20",
          },
        ],
      },
    });

    const first = await loadOrRefreshBenchmarks({
      cacheDir: dir,
      nowMs: Date.parse("2026-12-21T00:00:00Z"),
      fetcher: async () => new Response(goodPayload, { status: 200 }),
    });
    expect(first.status).toBe("fresh");
    expect(first.source).toBe("models.dev");
    const cachePath = path.join(dir, BENCHMARKS_FILE);
    expect(existsSync(cachePath)).toBe(false);
    const original = JSON.stringify(first.cache);
    writeFileSync(cachePath, original, { mode: 0o600 });

    // Force stale check after cooldown with failing download
    resetBenchmarkCooldowns();
    const failed = await loadOrRefreshBenchmarks({
      cacheDir: dir,
      nowMs: Date.parse("2026-12-30T00:00:00Z"),
      fetcher: async () => new Response("<html>bad</html>", { status: 503 }),
    });
    expect(failed.status).toBe("stale");
    expect(failed.warning).toContain("HTTP 503");
    expect(failed.cache?.models["gemini-helium"]?.benchmarks[0]?.score).toBe(62.5);

    // Oversized body rejected cleanly
    expect(() => parseModelsDevJson(goodPayload, "2026-12-30", 16)).toThrow();
    expect(() => parseModelsDevJson("{}", "2026-12-30")).toThrow();

    // Cooldown prevents immediate retry
    let calls = 0;
    const cooled = await loadOrRefreshBenchmarks({
      cacheDir: dir,
      nowMs: Date.parse("2026-12-30T00:10:00Z"),
      fetcher: async () => {
        calls++;
        return new Response(goodPayload, { status: 200 });
      },
    });
    expect(calls).toBe(0);
    expect(cooled.warning).toContain("cooldown");
    expect(readFileSync(cachePath, "utf8")).toBe(original);
  });

  test("refuses cross-version score sorting and reports missing scores as null/unknown", async () => {
    const dir = makeTempDir();
    writeFileSync(
      path.join(dir, BENCHMARKS_FILE),
      JSON.stringify({
        version: 1,
        source: "models.dev",
        date: "2026-12-29",
        models: {
          "gemini-helium": {
            id: "google/gemini-helium",
            name: "Gemini Helium",
            benchmarks: [
              {
                name: "Terminal-Bench",
                version: "4.0",
                score: 88,
                harness: "Codex",
                variant: "max effort",
                effort: "max",
                sourceKind: "models_dev",
                source: "https://example.com/40",
                costPerTask: 0.42,
                date: "2026-10-01",
              },
              {
                name: "Terminal-Bench",
                version: "4.1",
                score: 62.5,
                harness: "Claude Code",
                variant: "xhigh",
                effort: "xhigh",
                sourceKind: "models_dev",
                source: "https://example.com/41",
                date: "2026-12-20",
              },
              {
                name: "Terminal-Bench",
                version: "4.1",
                score: 40,
                costPerTask: 0.9,
                harness: "Codex",
                sourceKind: "models_dev",
                source: "https://example.com/priced-run",
              },
            ],
            overallIntelligence: null,
          },
        },
      }),
      { mode: 0o600 },
    );

    const paseo = fakePaseo([
      {
        provider: "google",
        models: [
          { id: "gemini-4-helium", label: "Gemini 4 Helium" },
          { id: "gemini-mystery-99", label: "Gemini Mystery" },
        ],
      },
    ]);
    const bridge = new UiBridge();

    // Without hexu-ui open, quota is null and unavailable
    const noVersion = await queryModelBenchmarks(
      paseo,
      bridge,
      { benchmark: "Terminal-Bench", sortBy: "score" },
      { cacheDir: dir, disableNetwork: true, nowMs: Date.parse("2026-12-30T00:00:00Z") },
    );
    expect(noVersion.ok).toBe(false);
    expect(String(noVersion.error)).toContain("version");

    const ok = await queryModelBenchmarks(
      paseo,
      bridge,
      { benchmark: "Terminal-Bench", version: "4.1", sortBy: "score" },
      { cacheDir: dir, disableNetwork: true, nowMs: Date.parse("2026-12-30T00:00:00Z") },
    );
    expect(ok.ok).toBe(true);
    expect(ok.quotaStatus).toContain("unavailable");
    const models = ok.models as Array<Record<string, unknown>>;
    expect(models).toHaveLength(2);
    expect(models[0]?.modelId).toBe("gemini-4-helium");
    expect(models[0]?.score).toBe(62.5);
    expect(models[0]?.scoreStatus).toBe("measured");
    expect(models[0]?.source).toBe("https://example.com/41");
    expect(models[0]?.date).toBe("2026-12-20");
    expect(models[0]?.costPerTask).toBeNull();
    expect(models[0]?.remainingQuotaPercent).toBeNull();
    const entries = models[0]?.benchmarks as Array<Record<string, unknown>>;
    expect(entries).toHaveLength(2);
    expect(entries[1]?.costPerTask).toBe(0.9);
    expect(entries[1]?.date).toBeNull();
    expect(entries[0]?.version).toBe("4.1");
    expect(entries[0]?.harness).toBe("Claude Code");
    expect(entries[0]?.effort).toBe("xhigh");

    // Unknown model must be null/unknown, never 0
    expect(models[1]?.modelId).toBe("gemini-mystery-99");
    expect(models[1]?.score).toBeNull();
    expect(models[1]?.scoreStatus).toBe("unknown");
    expect(models[1]?.costPerTask).toBeNull();
  });

  test("reads daemon usage without a hexu window and leaves missing quota unknown", async () => {
    const paseo = fakePaseo([
      { provider: "codex", models: [{ id: "model-with-quota" }, { id: "hidden", isSelectable: false }] },
      { provider: "opencode", models: [{ id: "model-without-quota" }] },
    ]);
    const requested: unknown[] = [];
    Object.assign(paseo, {
      usage: {
        async list(input: unknown) {
          requested.push(input);
          return {
            reports: [{
              sourceLabel: "Codex",
              fetchedAt: "2026-12-30T10:00:00Z",
              providerInstances: [{ id: "codex" }],
              report: {
                status: "available",
                windows: [{ label: "Daily", remainingPct: 73 }, { label: "Weekly" }],
              },
            }],
          };
        },
      },
    });
    const result = await queryModelBenchmarks(paseo, new UiBridge(), {}, { cacheDir: null, disableNetwork: true });
    expect(requested).toEqual([{ forceRefresh: false }]);
    expect(result.models).toMatchObject([
      { modelId: "model-with-quota", remainingQuotaPercent: 73, score: null },
      { modelId: "model-without-quota", remainingQuotaPercent: null, score: null },
    ]);
  });

  test("surfaces remaining subscription quota when hexu bridge responds and registers Manager tool", async () => {
    const dir = makeTempDir();
    const store = new ManagerStore(dir);
    const bridge = new UiBridge();
    const origRequest = bridge.request.bind(bridge);
    bridge.request = async (surface, payload) => {
      if (surface === "subscriptions") {
        return {
          ok: true,
          message: "ok",
          data: {
            accounts: [
              {
                id: "acc-1",
                family: "anthropic",
                label: "Work",
                status: "active",
                plan: "max",
                disabled: false,
                isDefault: true,
                limitedUntil: null,
                ceilingHit: false,
                windows: [{ label: "5h", usedPercent: 32.5, resetsAt: "2026-12-30T22:00:00Z" }],
              },
            ],
          },
        };
      }
      return origRequest(surface, payload);
    };

    const tools = buildManagerAgentTools({
      host: { id: "h1", label: "Host" },
      store,
      bridge,
      benchmarkOptions: { cacheDir: dir, disableNetwork: true },
    });
    const tool = tools.find((t) => t.name === "manager_model_benchmarks");
    expect(tool).toBeDefined();
    expect(buildManagerSystemPrompt([])).toContain("manager_model_benchmarks");

    const res = await tool!.execute(
      { benchmark: "Terminal-Bench", version: "4.1" },
      {
        paseo: fakePaseo([
          { provider: "anthropic", models: [{ id: "claude-opus-5-6", label: "Claude Opus 5.6" }] },
        ]),
        signal: new AbortController().signal,
      } as never,
    );
    const parsed = res.structuredContent as Record<string, unknown>;
    expect(parsed.ok).toBe(true);
    expect(parsed.quotaStatus).toBe("live");
    const models = parsed.models as Array<Record<string, unknown>>;
    expect(models[0]?.remainingQuotaPercent).toBe(67.5);
    expect(models[0]?.score).toBeNull();
    expect(models[0]?.scoreStatus).toBe("unknown");
  });
});
