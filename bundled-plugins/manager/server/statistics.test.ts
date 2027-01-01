import { Database } from "bun:sqlite";
import { afterEach, describe, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { statisticsResult } from "../shared/surface";
import { UiBridge } from "./actions";
import { buildManagerAgentTools } from "./agent-tools";
import { queryStatistics, resolveHexuUiStateDir } from "./statistics";
import { ManagerStore } from "./store";

const SLOT_SECS = 900;
const NOW_SEC = Math.floor(Date.parse("2026-12-30T12:00:00.000Z") / 1000);
const NOW_MS = NOW_SEC * 1000;
const PROMPT_SENTINEL = "SENTINEL_SECRET_PROMPT_XYZ_987654";
const TOKEN_SENTINEL = "API_KEY_SK_LIVE_SHOULD_NEVER_LEAK";

const tempDirs: string[] = [];

function makeTempDir(prefix = "manager-stats-"): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of tempDirs.splice(0)) {
    try {
      rmSync(dir, { recursive: true, force: true });
    } catch {
      // Best-effort cleanup if a test changed permissions.
    }
  }
});

const SAMPLE_PRICES = {
  date: "2026-12-29",
  vendors: {
    anthropic: {
      models: {
        "claude-opus-4-5": {
          cost: {
            input: 5.0,
            output: 25.0,
            cache_read: 0.5,
            cache_write: 6.25,
          },
        },
        "claude-haiku-5-5": {
          cost: {
            input: 0.1,
            output: 0.5,
            tiers: [
              {
                input: 0.5,
                output: 2.5,
                tier: { type: "context", size: 100_000 },
              },
            ],
          },
        },
        "claude-opus-5-5": {
          cost: { input: 4.0, output: 20.0 },
          experimental: {
            modes: {
              fast: { cost: { input: 8.0, output: 40.0 } },
            },
          },
        },
      },
    },
    google: {
      models: {
        "gemini-helium": {
          cost: { input: 1.0, output: 2.0 },
        },
      },
    },
  },
};

function createFixtureDb(
  stateDir: string,
  options: { wal?: boolean; withPrices?: boolean } = {},
): { dbPath: string; pricesPath: string } {
  mkdirSync(stateDir, { recursive: true });
  const dbPath = join(stateDir, "statistics.db");
  const pricesPath = join(stateDir, "model-prices.json");
  if (options.withPrices !== false) {
    writeFileSync(pricesPath, JSON.stringify(SAMPLE_PRICES), "utf8");
  }

  const db = new Database(dbPath, { create: true });
  if (options.wal) {
    db.exec("PRAGMA journal_mode = WAL;");
  }
  db.exec(`
    CREATE TABLE contexts (
      id INTEGER PRIMARY KEY, provider TEXT NOT NULL, vendor TEXT NOT NULL, model TEXT NOT NULL,
      effort TEXT NOT NULL, session TEXT NOT NULL, subagent TEXT NOT NULL, folder TEXT NOT NULL,
      fast INTEGER NOT NULL, us_only INTEGER NOT NULL
    );
    CREATE TABLE usage (
      slot INTEGER NOT NULL, context INTEGER NOT NULL, size_class INTEGER NOT NULL,
      input INTEGER NOT NULL, cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL,
      cache_write_hour INTEGER NOT NULL, output INTEGER NOT NULL, reasoning INTEGER NOT NULL,
      requests INTEGER NOT NULL, searches INTEGER NOT NULL, reported INTEGER NOT NULL,
      added INTEGER NOT NULL, removed INTEGER NOT NULL, edits INTEGER NOT NULL,
      PRIMARY KEY (slot, context, size_class)
    ) WITHOUT ROWID;
    CREATE TABLE agents (
      session TEXT PRIMARY KEY, agent TEXT NOT NULL, title TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE projects (
      folder TEXT PRIMARY KEY, project TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE prompts (
      prompt INTEGER NOT NULL, slot INTEGER NOT NULL, context INTEGER NOT NULL,
      count INTEGER NOT NULL, PRIMARY KEY (prompt, slot, context)
    ) WITHOUT ROWID;
    CREATE TABLE prompt_texts (
      prompt INTEGER PRIMARY KEY, text TEXT NOT NULL
    );
  `);

  const insertContext = db.prepare(
    "INSERT INTO contexts (id, provider, vendor, model, effort, session, subagent, folder, fast, us_only) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  );
  // Context 1: Claude opus in alpha project (2h ago)
  insertContext.run(1, "claude", "anthropic", "claude-opus-4-5-20251101", "high", "sess-a", "", "/work/alpha", 0, 1);
  // Context 2: Antigravity gemini-4-helium alias in beta project (2 days ago)
  insertContext.run(2, "antigravity", "", "gemini-4-helium", "medium", "sess-b", "", "/work/beta", 0, 0);
  // Context 3: Unpriced model with reported microdollars (10 days ago)
  insertContext.run(3, "codex", "openai", "codex-reported-only", "low", "sess-c", "", "/work/alpha", 0, 0);
  // Context 4: Unpriced model with zero reported cost (45 days ago)
  insertContext.run(4, "opencode", "unknown", "mystery-model", "none", "sess-d", "", "/work/gamma", 0, 0);
  // Context 5: Claude haiku tiered + fast opus (1h ago)
  insertContext.run(5, "claude", "anthropic", "claude-haiku-5-5", "low", "sess-a", "", "/work/alpha", 0, 0);
  insertContext.run(6, "claude", "anthropic", "claude-opus-5-5", "max", "sess-e", "", "/work/beta", 1, 0);

  db.prepare("INSERT INTO agents (session, agent, title) VALUES (?, ?, ?)").run("sess-a", "agt-1", "Alpha Worker");
  db.prepare("INSERT INTO agents (session, agent, title) VALUES (?, ?, ?)").run("sess-b", "agt-2", "Beta Analyst");
  db.prepare("INSERT INTO projects (folder, project) VALUES (?, ?)").run("/work/alpha", "hexu");
  db.prepare("INSERT INTO projects (folder, project) VALUES (?, ?)").run("/work/beta", "sortie");

  const insertUsage = db.prepare(
    "INSERT INTO usage VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
  );
  const slotNow = Math.floor(NOW_SEC / SLOT_SECS);
  // 2h ago: slotNow - 8 (2026-12-30)
  insertUsage.run(slotNow - 8, 1, 0, 1_000_000, 1_000_000, 1_000_000, 1_000_000, 1_000_000, 200_000, 10, 100, 0, 120, 30, 5);
  // 1h ago: slotNow - 4 (2026-12-30), size_class 2 (> 100_000 tier for haiku)
  insertUsage.run(slotNow - 4, 5, 2, 1_000_000, 0, 0, 0, 1_000_000, 0, 2, 0, 0, 10, 2, 1);
  // 1h ago: fast mode opus
  insertUsage.run(slotNow - 4, 6, 0, 500_000, 0, 0, 0, 500_000, 0, 1, 0, 0, 0, 0, 0);
  // 2d ago: slotNow - 192 (2026-12-28)
  insertUsage.run(slotNow - 192, 2, 0, 2_000_000, 0, 0, 0, 500_000, 100_000, 4, 0, 500_000, 40, 15, 3);
  // 10d ago: slotNow - 960 (2026-12-20), unpriced with reported USD = 2.50
  insertUsage.run(slotNow - 960, 3, 0, 100_000, 0, 0, 0, 50_000, 0, 3, 0, 2_500_000, 25, 5, 2);
  // 45d ago: slotNow - 4320 (2026-11-15), unpriced with reported = 0
  insertUsage.run(slotNow - 4320, 4, 0, 10_000, 0, 0, 0, 5_000, 0, 7, 0, 0, 1, 0, 1);

  // Populate forbidden prompt tables with sensitive sentinel strings.
  db.prepare("INSERT INTO prompt_texts (prompt, text) VALUES (?, ?)").run(1, PROMPT_SENTINEL);
  db.prepare("INSERT INTO prompt_texts (prompt, text) VALUES (?, ?)").run(2, TOKEN_SENTINEL);
  db.prepare("INSERT INTO prompts (prompt, slot, context, count) VALUES (?, ?, ?, ?)").run(1, slotNow - 8, 1, 5);
  db.prepare("INSERT INTO prompts (prompt, slot, context, count) VALUES (?, ?, ?, ?)").run(2, slotNow - 4, 5, 3);

  db.close();
  return { dbPath, pricesPath };
}

describe("resolveHexuUiStateDir", () => {
  test("respects HEXU_HOME and the default home", () => {
    expect(resolveHexuUiStateDir({ HEXU_HOME: "/custom/hexu" }, "linux", "/home/u")).toBe("/custom/hexu/ui");
    expect(resolveHexuUiStateDir({ HEXU_HOME: "~/trial" }, "linux", "/home/u")).toBe("/home/u/trial/ui");
    expect(resolveHexuUiStateDir({ HEXU_HOME: "relative" }, "linux", "/home/u")).toBeNull();
    expect(resolveHexuUiStateDir({}, "win32", "C:\\Users\\u")).toBe(join("C:\\Users\\u", ".hexu", "ui"));
    expect(resolveHexuUiStateDir({}, "linux", "/home/u")).toBe("/home/u/.hexu/ui");
    expect(resolveHexuUiStateDir({}, "linux", "relative-home")).toBeNull();
  });
});

describe("queryStatistics", () => {
  test("computes exact tokens, cost rules, code metrics, and timestamps across all 6 groupings", () => {
    const stateDir = makeTempDir();
    createFixtureDb(stateDir);

    const byModel = queryStatistics({ range: "all", groupBy: "model" }, { stateDir, now: NOW_MS });
    expect(statisticsResult.safeParse(byModel).success).toBe(true);
    expect(byModel.ok).toBe(true);
    expect(byModel.status).toBe("ok");
    expect(byModel.tables).toEqual({ usage: "ok", contexts: "ok", agents: "ok", projects: "ok" });
    expect(byModel.priceTable).toEqual({
      status: "ok",
      source: "model-prices.json",
      date: "2026-12-29",
      reason: null,
    });
    expect(byModel.timestamps.dbModifiedAt).toMatch(/^\d{4}-\d{2}-\d{2}T/);
    expect(byModel.timestamps.latestRecordedAt).toBe("2026-12-30T11:00:00.000Z");
    expect(byModel.timestamps.latestDbRecordedAt).toBe("2026-12-30T11:00:00.000Z");

    const opus = byModel.groups.find((g) => g.key === "claude-opus-4-5-20251101")!;
    // Reasoning (200k) is inside output (1M), never double-counted in total (5M).
    expect(opus.tokens).toEqual({
      input: 1_000_000,
      output: 1_000_000,
      reasoning: 200_000,
      cacheRead: 1_000_000,
      cacheWrite: 1_000_000,
      cacheWriteHour: 1_000_000,
      cache: 3_000_000,
      total: 5_000_000,
    });
    // US-only 1.1x: (5 + 25 + 0.5 + 6.25 + 10) * 1.1 + 100 * 0.01 = 46.75 * 1.1 + 1 = 52.425
    expect(opus.cost.estimatedUsd).toBe(52.425);
    // Saved: (3M * 5 * 1.1 / 1M) - (0.5 + 6.25 + 10) * 1.1 = 16.5 - 18.425 = -1.925
    expect(opus.cost.savedUsd).toBe(-1.925);
    expect(opus.requests).toBe(10);
    expect(opus.searches).toBe(100);
    expect(opus.code).toEqual({ linesAdded: 120, linesRemoved: 30, edits: 5 });

    // Tiered haiku (>100_000 => input 0.5, output 2.5 => 3.0)
    const haiku = byModel.groups.find((g) => g.key === "claude-haiku-5-5")!;
    expect(haiku.cost.estimatedUsd).toBe(3);

    // Fast mode opus (input 8, output 40 => 0.5M * 8 + 0.5M * 40 = 24)
    const fastOpus = byModel.groups.find((g) => g.key === "claude-opus-5-5")!;
    expect(fastOpus.cost.estimatedUsd).toBe(24);

    // Alias gemini-4-helium -> gemini-helium (2M * 1 + 0.5M * 2 = 3.0; reportedUsd still 0.5)
    const helium = byModel.groups.find((g) => g.key === "gemini-4-helium")!;
    expect(helium.cost.estimatedUsd).toBe(3);
    expect(helium.cost.reportedUsd).toBe(0.5);

    // Unpriced with reported cost uses reported microdollars (2.50)
    const reportedOnly = byModel.groups.find((g) => g.key === "codex-reported-only")!;
    expect(reportedOnly.cost.estimatedUsd).toBe(2.5);
    expect(reportedOnly.cost.reportedUsd).toBe(2.5);
    expect(reportedOnly.cost.unpricedRequests).toBe(0);

    // Unpriced with zero reported returns estimatedUsd "unavailable" instead of 0
    const mystery = byModel.groups.find((g) => g.key === "mystery-model")!;
    expect(mystery.cost.estimatedUsd).toBe("unavailable");
    expect(mystery.cost.unpricedRequests).toBe(7);

    // Sorted by cost descending (opus 52.425 first)
    expect(byModel.groups[0]!.key).toBe("claude-opus-4-5-20251101");

    const byProject = queryStatistics({ range: "all", groupBy: "project" }, { stateDir, now: NOW_MS });
    expect(byProject.groups.map((g) => g.key)).toEqual(["hexu", "sortie", "/work/gamma"]);

    const byEffort = queryStatistics({ range: "all", groupBy: "effort" }, { stateDir, now: NOW_MS });
    // low = haiku ($3.00) + codex-reported-only ($2.50) = $5.50 > medium ($3.00)
    expect(byEffort.groups.map((g) => g.key)).toEqual(["high", "max", "low", "medium", "none"]);

    const byProvider = queryStatistics({ range: "all", groupBy: "provider" }, { stateDir, now: NOW_MS });
    expect(byProvider.groups.map((g) => g.key)).toEqual(["claude", "antigravity", "codex", "opencode"]);

    const byAgent = queryStatistics({ range: "all", groupBy: "agent" }, { stateDir, now: NOW_MS });
    const agt1 = byAgent.groups.find((g) => g.key === "agt-1")!;
    expect(agt1.label).toBe("Alpha Worker");
    expect(agt1.agentId).toBe("agt-1");
    expect(agt1.requests).toBe(12);
    const fallbackAgent = byAgent.groups.find((g) => g.key === "sess-c")!;
    expect(fallbackAgent.label).toBeNull();
    expect(fallbackAgent.agentId).toBeNull();

    const byDay = queryStatistics({ range: "all", groupBy: "day" }, { stateDir, now: NOW_MS });
    expect(byDay.groups.map((g) => g.key)).toEqual([
      "2026-12-30",
      "2026-12-28",
      "2026-12-20",
      "2026-11-15",
    ]);
  });

  test("filters by time range, since/until, dimensions, and paginates results", () => {
    const stateDir = makeTempDir();
    createFixtureDb(stateDir);

    expect(queryStatistics({ range: "24h", groupBy: "day" }, { stateDir, now: NOW_MS }).groups.map((g) => g.key)).toEqual(["2026-12-30"]);
    expect(queryStatistics({ range: "7d", groupBy: "day" }, { stateDir, now: NOW_MS }).groups.map((g) => g.key)).toEqual(["2026-12-30", "2026-12-28"]);
    expect(queryStatistics({ range: "30d", groupBy: "day" }, { stateDir, now: NOW_MS }).groups.map((g) => g.key)).toEqual(["2026-12-30", "2026-12-28", "2026-12-20"]);
    expect(queryStatistics({ since: "2026-12-20", until: "2026-12-28", groupBy: "day" }, { stateDir, now: NOW_MS }).groups.map((g) => g.key)).toEqual(["2026-12-28", "2026-12-20"]);

    const invalidWindow = queryStatistics({ since: "2026-12-30", until: "2026-12-01" }, { stateDir, now: NOW_MS });
    expect(invalidWindow.status).toBe("unavailable");
    expect(invalidWindow.totals).toBe("unavailable");

    const byProjectName = queryStatistics({ range: "all", project: "hexu" }, { stateDir, now: NOW_MS });
    const byProjectFolder = queryStatistics({ range: "all", project: "/work/alpha" }, { stateDir, now: NOW_MS });
    expect(byProjectName.totals).toEqual(byProjectFolder.totals);
    expect(byProjectName.total).toBe(3);

    const byAgentId = queryStatistics({ range: "all", agent: "agt-1" }, { stateDir, now: NOW_MS });
    const bySession = queryStatistics({ range: "all", agent: "sess-a" }, { stateDir, now: NOW_MS });
    expect(byAgentId.totals).toEqual(bySession.totals);
    expect(byAgentId.total).toBe(2);

    const byProvider = queryStatistics({ range: "all", provider: "claude", model: "claude-haiku-5-5" }, { stateDir, now: NOW_MS });
    expect(byProvider.total).toBe(1);
    expect(byProvider.groups[0]!.key).toBe("claude-haiku-5-5");

    const page1 = queryStatistics({ range: "all", groupBy: "model", limit: 2, offset: 0 }, { stateDir, now: NOW_MS });
    const page2 = queryStatistics({ range: "all", groupBy: "model", limit: 2, offset: 2 }, { stateDir, now: NOW_MS });
    expect(page1.total).toBe(6);
    expect(page1.groups).toHaveLength(2);
    expect(page1.hasMore).toBe(true);
    expect(page2.offset).toBe(2);
    expect(page2.groups).toHaveLength(2);
    expect(page2.hasMore).toBe(true);
    expect(page1.groups[0]!.key).not.toBe(page2.groups[0]!.key);
  });

  test("handles missing, unreadable, corrupt, and partial schemas with unavailable", () => {
    // Missing DB never creates one
    const missingDir = makeTempDir();
    const missingRes = queryStatistics({ range: "7d" }, { stateDir: missingDir, now: NOW_MS });
    expect(missingRes.ok).toBe(false);
    expect(missingRes.status).toBe("unavailable");
    expect(missingRes.totals).toBe("unavailable");
    expect(missingRes.timestamps.latestRecordedAt).toBe("unavailable");
    expect(existsSync(join(missingDir, "statistics.db"))).toBe(false);

    // Directory at dbPath
    const dirAsDb = makeTempDir();
    mkdirSync(join(dirAsDb, "statistics.db"));
    expect(queryStatistics({}, { stateDir: dirAsDb, now: NOW_MS }).status).toBe("unavailable");

    // Corrupt file
    const corruptDir = makeTempDir();
    writeFileSync(join(corruptDir, "statistics.db"), "not a sqlite database");
    expect(queryStatistics({}, { stateDir: corruptDir, now: NOW_MS }).status).toBe("unavailable");

    // Missing required table
    const noUsageDir = makeTempDir();
    const noUsage = new Database(join(noUsageDir, "statistics.db"), { create: true });
    noUsage.exec("CREATE TABLE contexts (id INTEGER PRIMARY KEY);");
    noUsage.close();
    const noUsageRes = queryStatistics({}, { stateDir: noUsageDir, now: NOW_MS });
    expect(noUsageRes.status).toBe("unavailable");
    expect(noUsageRes.tables.usage).toBe("unavailable");
    expect(noUsageRes.tables.contexts).toBe("ok");

    // Missing optional tables (agents, projects) and missing metric columns (edits, cache_write_hour)
    const partialDir = makeTempDir();
    const partialDb = new Database(join(partialDir, "statistics.db"), { create: true });
    partialDb.exec(`
      CREATE TABLE contexts (
        id INTEGER PRIMARY KEY, provider TEXT, vendor TEXT, model TEXT,
        effort TEXT, session TEXT, folder TEXT
      );
      CREATE TABLE usage (
        slot INTEGER, context INTEGER, input INTEGER, cache_read INTEGER,
        cache_write INTEGER, output INTEGER, requests INTEGER, reported INTEGER,
        added INTEGER, removed INTEGER
      );
    `);
    partialDb.prepare("INSERT INTO contexts VALUES (1, 'claude', 'anthropic', 'claude-opus-4-5', 'high', 's1', '/p1')").run();
    partialDb.prepare("INSERT INTO usage VALUES (?, 1, 100, 20, 10, 50, 1, 1500000, 4, 1)").run(Math.floor(NOW_SEC / SLOT_SECS));
    partialDb.close();
    const partialRes = queryStatistics({ range: "7d", groupBy: "project" }, { stateDir: partialDir, now: NOW_MS });
    expect(partialRes.status).toBe("ok");
    expect(partialRes.tables.agents).toBe("unavailable");
    expect(partialRes.tables.projects).toBe("unavailable");
    expect(partialRes.groups[0]!.key).toBe("/p1");
    expect(partialRes.totals !== "unavailable" && partialRes.totals.code.edits).toBe("unavailable");
    expect(partialRes.totals !== "unavailable" && partialRes.totals.tokens.cacheWriteHour).toBe("unavailable");
    expect(partialRes.totals !== "unavailable" && partialRes.totals.tokens.cache).toBe("unavailable");
    expect(partialRes.totals !== "unavailable" && partialRes.totals.tokens.total).toBe("unavailable");
    expect(partialRes.totals !== "unavailable" && partialRes.totals.cost.reportedUsd).toBe(1.5);
    expect(partialRes.totals !== "unavailable" && partialRes.totals.cost.estimatedUsd).toBe("unavailable");
    expect(partialRes.priceTable.status).toBe("unavailable");

    // Unreadable file check (skip only when running as root)
    if (typeof process.getuid === "function" && process.getuid() !== 0) {
      const lockedDir = makeTempDir();
      const { dbPath } = createFixtureDb(lockedDir);
      chmodSync(dbPath, 0o000);
      try {
        const lockedRes = queryStatistics({}, { stateDir: lockedDir, now: NOW_MS });
        expect(lockedRes.status).toBe("unavailable");
        expect(lockedRes.totals).toBe("unavailable");
      } finally {
        chmodSync(dbPath, 0o600);
      }
    }
  });

  test("no server file imports a Bun module, which the daemon's plugin compiler cannot resolve", () => {
    const sources = readdirSync(import.meta.dir).filter((name) => name.endsWith(".ts") && !name.endsWith(".test.ts"));
    expect(sources).toContain("statistics.ts");
    for (const name of sources) {
      expect(readFileSync(join(import.meta.dir, name), "utf8"), name).not.toMatch(/["']bun(:[a-z]+)?["']/);
    }
  });

  test("never reads, references, or returns prompts or prompt_texts tables", () => {
    const source = readFileSync(join(import.meta.dir, "statistics.ts"), "utf8");
    expect(source).not.toMatch(/\bprompts\b/i);
    expect(source).not.toMatch(/\bprompt_texts\b/i);

    const stateDir = makeTempDir();
    const { dbPath } = createFixtureDb(stateDir);
    const before = readFileSync(dbPath);
    for (const groupBy of ["project", "model", "effort", "agent", "provider", "day"] as const) {
      const res = queryStatistics({ range: "all", groupBy }, { stateDir, now: NOW_MS });
      const text = JSON.stringify(res);
      expect(text).not.toContain(PROMPT_SENTINEL);
      expect(text).not.toContain(TOKEN_SENTINEL);
    }
    const after = readFileSync(dbPath);
    expect(after.equals(before)).toBe(true);
    expect(existsSync(`${dbPath}-wal`)).toBe(false);
    expect(existsSync(`${dbPath}-shm`)).toBe(false);
  });

  test("reads WAL-mode database read-only and works via manager_statistics tool with HEXU_HOME", async () => {
    const hexuHome = makeTempDir();
    const stateDir = join(hexuHome, "ui");
    createFixtureDb(stateDir, { wal: true });

    const previous = process.env.HEXU_HOME;
    process.env.HEXU_HOME = hexuHome;
    try {
      const storeDir = makeTempDir("manager-store-");
      const tools = buildManagerAgentTools({
        host: { id: "local", label: "Local" },
        store: new ManagerStore(storeDir),
        bridge: new UiBridge(),
      });
      const statsTool = tools.find((tool) => tool.name === "manager_statistics");
      expect(statsTool).toBeDefined();

      const out = await statsTool!.execute(
        { range: "all", groupBy: "provider", limit: 10 },
        { paseo: {} as never, signal: new AbortController().signal },
      );
      expect(out.isError).toBeUndefined();
      const parsed = statisticsResult.parse(out.structuredContent);
      expect(parsed.status).toBe("ok");
      expect(parsed.groups.map((g) => g.key)).toEqual(["claude", "antigravity", "codex", "opencode"]);
      expect(JSON.stringify(parsed)).not.toContain(PROMPT_SENTINEL);
      expect(JSON.stringify(parsed)).not.toContain(TOKEN_SENTINEL);

      // Missing DB returns explicit unavailable with isError: true
      process.env.HEXU_HOME = makeTempDir("manager-stats-missing-");
      const missingOut = await statsTool!.execute(
        { range: "7d" },
        { paseo: {} as never, signal: new AbortController().signal },
      );
      expect(missingOut.isError).toBe(true);
      const missingParsed = statisticsResult.parse(missingOut.structuredContent);
      expect(missingParsed.status).toBe("unavailable");
      expect(missingParsed.totals).toBe("unavailable");
    } finally {
      if (previous === undefined) delete process.env.HEXU_HOME;
      else process.env.HEXU_HOME = previous;
    }
  });
});
