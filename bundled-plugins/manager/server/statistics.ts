import { existsSync, readFileSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { z } from "zod";
import type { statisticsQuery, StatisticsResult } from "../shared/surface";

type StatisticsInput = z.output<typeof statisticsQuery.input>;
type GroupBy = StatisticsResult["groupBy"];
type RangePreset = StatisticsResult["timestamps"]["window"]["range"];
type MetricValue = number | "unavailable";

const DB_FILE = "statistics.db";
const PRICES_FILE = "model-prices.json";
const SLOT_SECS = 15 * 60;
const DEFAULT_RANGE: RangePreset = "7d";
const DEFAULT_GROUP_BY: GroupBy = "model";
const DEFAULT_LIMIT = 20;
const MAX_LIMIT = 100;

const RANGE_SECONDS: Record<Exclude<RangePreset, "all">, number> = {
  "24h": 86_400,
  "7d": 7 * 86_400,
  "30d": 30 * 86_400,
  "90d": 90 * 86_400,
};

// Matches native/hexu-ui/src/statistics/prices.rs.
const PRICE_STEPS = [32_000, 100_000, 128_000, 200_000, 256_000, 272_000, 512_000] as const;
const PRICE_MAKERS = [
  "anthropic",
  "openai",
  "google",
  "xai",
  "deepseek",
  "zai",
  "moonshotai",
  "minimax",
  "mistral",
  "alibaba",
  "xiaomi",
  "meta",
  "stepfun",
  "nvidia",
] as const;
const PRICE_RESELLERS = ["opencode", "opencode-go", "openrouter"] as const;
const MODEL_ALIASES: Record<string, string> = {
  "gemini-4-helium": "gemini-helium",
};
const HOUR_CACHE_MULT = 2.0;
const US_ONLY_MULT = 1.1;
const SEARCH_USD = 0.01;

const ALLOWED_TABLES = new Set(["usage", "contexts", "agents", "projects"]);
const USAGE_METRIC_COLS = [
  "input",
  "cache_read",
  "cache_write",
  "cache_write_hour",
  "output",
  "reasoning",
  "requests",
  "searches",
  "reported",
  "added",
  "removed",
  "edits",
] as const;
type UsageMetricCol = (typeof USAGE_METRIC_COLS)[number];

interface Rates {
  input: number;
  output: number;
  cache_read?: number;
  cache_write?: number;
}

interface ModelPrice {
  base: Rates;
  tiers: Array<{ size: number; rates: Rates }>;
  isAnthropic: boolean;
}

interface RawPriceModel {
  cost?: {
    input?: number;
    output?: number;
    cache_read?: number;
    cache_write?: number;
    tiers?: Array<{
      input?: number;
      output?: number;
      cache_read?: number;
      cache_write?: number;
      tier?: { type?: string; size?: number };
    }>;
  };
  experimental?: {
    modes?: {
      fast?: {
        cost?: {
          input?: number;
          output?: number;
          cache_read?: number;
          cache_write?: number;
        };
      };
    };
  };
}

interface PriceTable {
  status: "ok" | "unavailable";
  source: string | null;
  date: string | null;
  reason: string | null;
  vendors: Record<string, { models: Record<string, RawPriceModel> }>;
}

export interface StatisticsQueryOptions {
  stateDir?: string;
  dbPath?: string;
  pricesPath?: string;
  now?: number;
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
  home?: string;
}

function isAbsoluteForPlatform(p: string, isWindows: boolean): boolean {
  if (!p) return false;
  if (isWindows) {
    return /^[A-Za-z]:[\\/]/.test(p) || p.startsWith("\\\\");
  }
  return p.startsWith("/");
}

/**
 * Mirrors native/hexu-ui/src/session.rs state_dir: $HEXU_HOME/ui, or ~/.hexu/ui.
 */
export function resolveHexuUiStateDir(
  env: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform,
  home: string = homedir(),
): string | null {
  const isAbsolute = (path: string) => isAbsoluteForPlatform(path, platform === "win32");
  const set = env.HEXU_HOME?.replace(/^~(?=$|[\\/])/, home);
  if (set) return isAbsolute(set) ? join(set, "ui") : null;
  return isAbsolute(home) ? join(home, ".hexu", "ui") : null;
}

function roundUsd(value: number): number {
  return Math.round(value * 1_000_000) / 1_000_000;
}

function isoFromSeconds(seconds: number): string {
  return new Date(seconds * 1000).toISOString();
}

function parseTimeBound(
  raw: string | number,
  edge: "since" | "until",
): { seconds: number; ok: true } | { ok: false; reason: string } {
  if (typeof raw === "number") {
    if (!Number.isFinite(raw) || raw < 0) {
      return { ok: false, reason: `Invalid ${edge} timestamp.` };
    }
    return { ok: true, seconds: Math.floor(raw) };
  }
  const trimmed = raw.trim();
  if (/^\d{4}-\d{2}-\d{2}$/.test(trimmed)) {
    const startMs = Date.parse(`${trimmed}T00:00:00.000Z`);
    if (Number.isNaN(startMs)) {
      return { ok: false, reason: `Invalid ${edge} date "${trimmed}".` };
    }
    const seconds = Math.floor(startMs / 1000);
    return { ok: true, seconds: edge === "until" ? seconds + 86_399 : seconds };
  }
  if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
    const num = Number(trimmed);
    if (!Number.isFinite(num) || num < 0) {
      return { ok: false, reason: `Invalid ${edge} timestamp "${trimmed}".` };
    }
    return { ok: true, seconds: Math.floor(num) };
  }
  const parsedMs = Date.parse(trimmed);
  if (Number.isNaN(parsedMs)) {
    return { ok: false, reason: `Invalid ${edge} timestamp "${trimmed}".` };
  }
  return { ok: true, seconds: Math.floor(parsedMs / 1000) };
}

function toFiniteNumber(raw: unknown): number {
  return typeof raw === "number" && Number.isFinite(raw) ? raw : 0;
}

function normalizeRates(raw: {
  input?: number;
  output?: number;
  cache_read?: number;
  cache_write?: number;
} | undefined): Rates | null {
  if (!raw || typeof raw !== "object") return null;
  const input = typeof raw.input === "number" && Number.isFinite(raw.input) ? raw.input : 0;
  const output = typeof raw.output === "number" && Number.isFinite(raw.output) ? raw.output : 0;
  const rates: Rates = { input, output };
  if (typeof raw.cache_read === "number" && Number.isFinite(raw.cache_read)) {
    rates.cache_read = raw.cache_read;
  }
  if (typeof raw.cache_write === "number" && Number.isFinite(raw.cache_write)) {
    rates.cache_write = raw.cache_write;
  }
  return rates;
}

function isFreeRate(rates: Rates): boolean {
  return rates.input === 0 && rates.output === 0;
}

function withoutModelSuffix(model: string): string {
  const bracket = model.indexOf("[");
  const base = bracket >= 0 ? model.slice(0, bracket) : model;
  const match = base.match(/^(.*)[-@](\d{8})$/);
  return match ? match[1]! : base;
}

function loadPriceTable(pricesPath: string | null): PriceTable {
  if (!pricesPath || !existsSync(pricesPath)) {
    return {
      status: "unavailable",
      source: null,
      date: null,
      reason: "Price table model-prices.json not found in state directory.",
      vendors: {},
    };
  }
  try {
    const raw = JSON.parse(readFileSync(pricesPath, "utf8")) as {
      date?: unknown;
      vendors?: unknown;
    };
    if (!raw || typeof raw !== "object" || !raw.vendors || typeof raw.vendors !== "object" || Array.isArray(raw.vendors)) {
      return {
        status: "unavailable",
        source: null,
        date: null,
        reason: "Price table model-prices.json has an unrecognized format.",
        vendors: {},
      };
    }
    return {
      status: "ok",
      source: PRICES_FILE,
      date: typeof raw.date === "string" ? raw.date : null,
      reason: null,
      vendors: raw.vendors as Record<string, { models: Record<string, RawPriceModel> }>,
    };
  } catch {
    return {
      status: "unavailable",
      source: null,
      date: null,
      reason: "Price table model-prices.json could not be read or parsed.",
      vendors: {},
    };
  }
}

function lookupRawModel(
  table: PriceTable,
  vendor: string,
  model: string,
): RawPriceModel | null {
  const models = table.vendors[vendor]?.models;
  if (!models || typeof models !== "object") return null;
  const entry = models[model] ?? models[withoutModelSuffix(model)];
  return entry?.cost ? entry : null;
}

function toModelPrice(entry: RawPriceModel, vendor: string, fast: boolean): ModelPrice | null {
  const baseCost = normalizeRates(entry.cost);
  if (!baseCost) return null;
  const isAnthropic = vendor === "anthropic";
  if (fast) {
    const fastRates = normalizeRates(entry.experimental?.modes?.fast?.cost);
    if (fastRates) {
      return { base: fastRates, tiers: [], isAnthropic };
    }
  }
  const tiers: Array<{ size: number; rates: Rates }> = [];
  if (Array.isArray(entry.cost?.tiers)) {
    for (const tier of entry.cost.tiers) {
      if (tier?.tier?.type !== "context" || typeof tier.tier.size !== "number") continue;
      const rates = normalizeRates(tier);
      if (rates) tiers.push({ size: tier.tier.size, rates });
    }
    tiers.sort((a, b) => a.size - b.size);
  }
  return { base: baseCost, tiers, isAnthropic };
}

function findModelPrice(
  table: PriceTable,
  vendor: string,
  model: string,
  fast: boolean,
): ModelPrice | null {
  if (table.status !== "ok" || !model) return null;
  const aliased = MODEL_ALIASES[model] ?? model;
  const slash = aliased.lastIndexOf("/");
  const bare = slash >= 0 ? aliased.slice(slash + 1) : aliased;
  const candidates = [vendor, ...PRICE_MAKERS, ...PRICE_RESELLERS];
  let freeMatch: ModelPrice | null = null;
  for (const candidateVendor of candidates) {
    for (const candidateModel of [aliased, bare]) {
      const entry = lookupRawModel(table, candidateVendor, candidateModel);
      if (!entry) continue;
      const price = toModelPrice(entry, candidateVendor, fast);
      if (!price) continue;
      if (isFreeRate(price.base) && price.tiers.length === 0) {
        freeMatch ??= price;
      } else {
        return price;
      }
    }
  }
  const paidName = aliased.endsWith("-free") || aliased.endsWith(":free")
    ? aliased.slice(0, -5)
    : null;
  if (paidName) {
    return findModelPrice(table, vendor, paidName, fast) ?? freeMatch;
  }
  return freeMatch;
}

interface RowCostInput {
  input: number;
  cacheRead: number;
  cacheWrite: number;
  cacheWriteHour: number;
  output: number;
  searches: number;
  reported: number;
  requests: number;
  sizeClass: number;
  usOnly: boolean;
}

function computeRowDollars(price: ModelPrice, row: RowCostInput): { total: number; saved: number } {
  const stepIndex = row.sizeClass - 1;
  const above = stepIndex >= 0 ? PRICE_STEPS[stepIndex] : undefined;
  let rates = price.base;
  if (above !== undefined) {
    for (let i = price.tiers.length - 1; i >= 0; i -= 1) {
      if (price.tiers[i]!.size <= above) {
        rates = price.tiers[i]!.rates;
        break;
      }
    }
  }
  const factor = (row.usOnly && price.isAnthropic ? US_ONLY_MULT : 1.0) / 1_000_000;
  const tokenCost = (tokens: number, rate: number) => tokens * rate * factor;
  const writeRate = rates.cache_write ?? rates.input;
  const hourRate = price.isAnthropic ? rates.input * HOUR_CACHE_MULT : writeRate;
  const cacheReadCost = tokenCost(row.cacheRead, rates.cache_read ?? rates.input);
  const cacheWriteCost =
    tokenCost(row.cacheWrite, writeRate) + tokenCost(row.cacheWriteHour, hourRate);
  const cachedTokens = row.cacheRead + row.cacheWrite + row.cacheWriteHour;
  const total =
    tokenCost(row.input, rates.input) +
    cacheReadCost +
    cacheWriteCost +
    tokenCost(row.output, rates.output) +
    (price.isAnthropic ? row.searches * SEARCH_USD : 0);
  const saved = tokenCost(cachedTokens, rates.input) - cacheReadCost - cacheWriteCost;
  return { total, saved };
}

function unavailableTokens() {
  return {
    input: "unavailable" as const,
    output: "unavailable" as const,
    reasoning: "unavailable" as const,
    cacheRead: "unavailable" as const,
    cacheWrite: "unavailable" as const,
    cacheWriteHour: "unavailable" as const,
    cache: "unavailable" as const,
    total: "unavailable" as const,
  };
}

function unavailableCost() {
  return {
    estimatedUsd: "unavailable" as const,
    reportedUsd: "unavailable" as const,
    savedUsd: "unavailable" as const,
    unpricedRequests: "unavailable" as const,
  };
}

interface Accumulator {
  key: string;
  label: string | null;
  agentId: string | null;
  input: number;
  cacheRead: number;
  cacheWrite: number;
  cacheWriteHour: number;
  output: number;
  reasoning: number;
  requests: number;
  searches: number;
  reported: number;
  added: number;
  removed: number;
  edits: number;
  estimatedUsd: number;
  savedUsd: number;
  pricedRows: number;
  reportedUnpricedRows: number;
  unpricedRequests: number;
  sessions: Set<string>;
  latestSlot: number | null;
}

function newAccumulator(key: string, label: string | null, agentId: string | null): Accumulator {
  return {
    key,
    label,
    agentId,
    input: 0,
    cacheRead: 0,
    cacheWrite: 0,
    cacheWriteHour: 0,
    output: 0,
    reasoning: 0,
    requests: 0,
    searches: 0,
    reported: 0,
    added: 0,
    removed: 0,
    edits: 0,
    estimatedUsd: 0,
    savedUsd: 0,
    pricedRows: 0,
    reportedUnpricedRows: 0,
    unpricedRequests: 0,
    sessions: new Set(),
    latestSlot: null,
  };
}

interface MetricAvailability {
  has: (col: UsageMetricCol) => boolean;
  canEstimateCost: boolean;
  hasCache: boolean;
  hasTotalTokens: boolean;
  hasPriceTable: boolean;
}

function finalizeMetrics(acc: Accumulator, avail: MetricAvailability) {
  const val = (col: UsageMetricCol, n: number): MetricValue => (avail.has(col) ? n : "unavailable");
  const cache: MetricValue = avail.hasCache
    ? acc.cacheRead + acc.cacheWrite + acc.cacheWriteHour
    : "unavailable";
  const totalTokens: MetricValue = avail.hasTotalTokens
    ? acc.input + acc.cacheRead + acc.cacheWrite + acc.cacheWriteHour + acc.output
    : "unavailable";
  const reportedUsd: MetricValue = avail.has("reported")
    ? roundUsd(acc.reported / 1_000_000)
    : "unavailable";
  const hasOnlyUnpricedRequests =
    acc.unpricedRequests > 0 && acc.pricedRows === 0 && acc.reportedUnpricedRows === 0;
  const estimatedUsd: MetricValue =
    avail.hasPriceTable && avail.canEstimateCost && !hasOnlyUnpricedRequests
      ? roundUsd(acc.estimatedUsd)
      : "unavailable";
  const savedUsd: MetricValue =
    avail.hasPriceTable && avail.canEstimateCost && !hasOnlyUnpricedRequests
      ? roundUsd(acc.savedUsd)
      : "unavailable";
  const unpricedRequests: MetricValue =
    avail.hasPriceTable && avail.has("requests") ? acc.unpricedRequests : "unavailable";

  return {
    tokens: {
      input: val("input", acc.input),
      output: val("output", acc.output),
      reasoning: val("reasoning", acc.reasoning),
      cacheRead: val("cache_read", acc.cacheRead),
      cacheWrite: val("cache_write", acc.cacheWrite),
      cacheWriteHour: val("cache_write_hour", acc.cacheWriteHour),
      cache,
      total: totalTokens,
    },
    cost: {
      estimatedUsd,
      reportedUsd,
      savedUsd,
      unpricedRequests,
    },
    requests: val("requests", acc.requests),
    searches: val("searches", acc.searches),
    code: {
      linesAdded: val("added", acc.added),
      linesRemoved: val("removed", acc.removed),
      edits: val("edits", acc.edits),
    },
    sessions: acc.sessions.size,
  };
}

function unavailableResult(params: {
  reason: string;
  dbPath: string | null;
  groupBy: GroupBy;
  range: RangePreset;
  sinceIso: string | null;
  untilIso: string | null;
  filters: StatisticsResult["filters"];
  queriedAt: string;
  dbModifiedAt: string | "unavailable" | null;
  tables: StatisticsResult["tables"];
  priceTable: StatisticsResult["priceTable"];
  limit: number;
  offset: number;
}): StatisticsResult {
  return {
    ok: false,
    status: "unavailable",
    reason: params.reason,
    dbPath: params.dbPath,
    groupBy: params.groupBy,
    filters: params.filters,
    timestamps: {
      queriedAt: params.queriedAt,
      dbModifiedAt: params.dbModifiedAt,
      earliestRecordedAt: "unavailable",
      latestRecordedAt: "unavailable",
      latestDbRecordedAt: "unavailable",
      window: {
        range: params.range,
        since: params.sinceIso,
        until: params.untilIso,
        slotSeconds: SLOT_SECS,
        timezone: "UTC",
      },
    },
    tables: params.tables,
    priceTable: params.priceTable,
    totals: "unavailable",
    groups: [],
    total: 0,
    limit: params.limit,
    offset: params.offset,
    hasMore: false,
  };
}

function readTableColumns(db: DatabaseSync, table: "usage" | "contexts" | "agents" | "projects"): Set<string> {
  if (!ALLOWED_TABLES.has(table)) return new Set();
  const rows = db.prepare(`PRAGMA table_info('${table}')`).all() as Array<{ name?: unknown }>;
  const cols = new Set<string>();
  for (const row of rows) {
    if (typeof row.name === "string") cols.add(row.name);
  }
  return cols;
}

function compareMetricDesc(a: MetricValue, b: MetricValue): number {
  if (typeof a === "number" && typeof b === "number") return b - a;
  if (typeof a === "number") return -1;
  if (typeof b === "number") return 1;
  return 0;
}

/**
 * Queries hexu-ui's statistics.db strictly read-only.
 * Queries ONLY usage, contexts, agents, and projects tables.
 * Never opens, reads, creates, modifies, or migrates any other table or file.
 */
export function queryStatistics(
  input: StatisticsInput = {},
  options: StatisticsQueryOptions = {},
): StatisticsResult {
  const nowSec = Math.floor((options.now ?? Date.now()) / 1000);
  const queriedAt = isoFromSeconds(nowSec);
  const groupBy: GroupBy = input.groupBy ?? DEFAULT_GROUP_BY;
  const range: RangePreset = input.range ?? DEFAULT_RANGE;
  const limit = Math.min(Math.max(input.limit ?? DEFAULT_LIMIT, 1), MAX_LIMIT);
  const offset = Math.max(input.offset ?? 0, 0);
  const filters: StatisticsResult["filters"] = {
    project: input.project ?? null,
    model: input.model ?? null,
    provider: input.provider ?? null,
    effort: input.effort ?? null,
    agent: input.agent ?? null,
  };

  const stateDir = options.stateDir ?? resolveHexuUiStateDir(options.env, options.platform, options.home);
  const dbPath = options.dbPath ?? (stateDir ? join(stateDir, DB_FILE) : null);
  const pricesPath = options.pricesPath ?? (stateDir ? join(stateDir, PRICES_FILE) : null);

  const emptyTables: StatisticsResult["tables"] = {
    usage: "unavailable",
    contexts: "unavailable",
    agents: "unavailable",
    projects: "unavailable",
  };

  const priceTable = loadPriceTable(pricesPath);
  const priceMeta: StatisticsResult["priceTable"] = {
    status: priceTable.status,
    source: priceTable.source,
    date: priceTable.date,
    reason: priceTable.reason,
  };

  let endSec: number | null = null;
  if (input.until !== undefined) {
    const parsed = parseTimeBound(input.until, "until");
    if (!parsed.ok) {
      return unavailableResult({
        reason: parsed.reason,
        dbPath,
        groupBy,
        range,
        sinceIso: null,
        untilIso: null,
        filters,
        queriedAt,
        dbModifiedAt: "unavailable",
        tables: emptyTables,
        priceTable: priceMeta,
        limit,
        offset,
      });
    }
    endSec = parsed.seconds;
  }

  let startSec: number | null = null;
  if (input.since !== undefined) {
    const parsed = parseTimeBound(input.since, "since");
    if (!parsed.ok) {
      return unavailableResult({
        reason: parsed.reason,
        dbPath,
        groupBy,
        range,
        sinceIso: null,
        untilIso: endSec !== null ? isoFromSeconds(endSec) : null,
        filters,
        queriedAt,
        dbModifiedAt: "unavailable",
        tables: emptyTables,
        priceTable: priceMeta,
        limit,
        offset,
      });
    }
    startSec = parsed.seconds;
  } else if (range !== "all") {
    const anchor = endSec ?? nowSec;
    startSec = anchor - RANGE_SECONDS[range];
  }

  const sinceIso = startSec !== null ? isoFromSeconds(startSec) : null;
  const untilIso = endSec !== null ? isoFromSeconds(endSec) : null;

  if (startSec !== null && endSec !== null && startSec > endSec) {
    return unavailableResult({
      reason: "Invalid time window: since must be less than or equal to until.",
      dbPath,
      groupBy,
      range,
      sinceIso,
      untilIso,
      filters,
      queriedAt,
      dbModifiedAt: "unavailable",
      tables: emptyTables,
      priceTable: priceMeta,
      limit,
      offset,
    });
  }

  if (!dbPath) {
    return unavailableResult({
      reason: "Could not resolve hexu state directory for statistics.db.",
      dbPath: null,
      groupBy,
      range,
      sinceIso,
      untilIso,
      filters,
      queriedAt,
      dbModifiedAt: "unavailable",
      tables: emptyTables,
      priceTable: priceMeta,
      limit,
      offset,
    });
  }

  let dbModifiedAt: string | "unavailable" = "unavailable";
  try {
    const st = statSync(dbPath);
    if (!st.isFile()) {
      return unavailableResult({
        reason: "Statistics database path is not a regular file.",
        dbPath,
        groupBy,
        range,
        sinceIso,
        untilIso,
        filters,
        queriedAt,
        dbModifiedAt: "unavailable",
        tables: emptyTables,
        priceTable: priceMeta,
        limit,
        offset,
      });
    }
    dbModifiedAt = new Date(st.mtimeMs).toISOString();
  } catch (err) {
    const code = (err as NodeJS.ErrnoException)?.code;
    const reason =
      code === "ENOENT"
        ? "Statistics database not found."
        : "Statistics database is unreadable.";
    return unavailableResult({
      reason,
      dbPath,
      groupBy,
      range,
      sinceIso,
      untilIso,
      filters,
      queriedAt,
      dbModifiedAt: "unavailable",
      tables: emptyTables,
      priceTable: priceMeta,
      limit,
      offset,
    });
  }

  let db: DatabaseSync | null = null;
  try {
    db = new DatabaseSync(dbPath, { readOnly: true });
    const foundRows = db
      .prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('usage', 'contexts', 'agents', 'projects')",
      )
      .all() as Array<{ name: string }>;
    const foundTables = new Set(foundRows.map((row) => row.name));
    const tables: StatisticsResult["tables"] = {
      usage: foundTables.has("usage") ? "ok" : "unavailable",
      contexts: foundTables.has("contexts") ? "ok" : "unavailable",
      agents: foundTables.has("agents") ? "ok" : "unavailable",
      projects: foundTables.has("projects") ? "ok" : "unavailable",
    };

    if (tables.usage !== "ok" || tables.contexts !== "ok") {
      const missing = [
        tables.usage !== "ok" ? "usage" : null,
        tables.contexts !== "ok" ? "contexts" : null,
      ].filter(Boolean);
      return unavailableResult({
        reason: `Required table(s) missing from statistics.db: ${missing.join(", ")}.`,
        dbPath,
        groupBy,
        range,
        sinceIso,
        untilIso,
        filters,
        queriedAt,
        dbModifiedAt,
        tables,
        priceTable: priceMeta,
        limit,
        offset,
      });
    }

    const usageCols = readTableColumns(db, "usage");
    const contextCols = readTableColumns(db, "contexts");
    if (!usageCols.has("slot") || !usageCols.has("context") || !contextCols.has("id")) {
      return unavailableResult({
        reason: "Statistics database schema is missing required join or slot columns.",
        dbPath,
        groupBy,
        range,
        sinceIso,
        untilIso,
        filters,
        queriedAt,
        dbModifiedAt,
        tables,
        priceTable: priceMeta,
        limit,
        offset,
      });
    }

    const agentCols = tables.agents === "ok" ? readTableColumns(db, "agents") : new Set<string>();
    const projectCols = tables.projects === "ok" ? readTableColumns(db, "projects") : new Set<string>();
    const joinAgents =
      tables.agents === "ok" &&
      contextCols.has("session") &&
      agentCols.has("session") &&
      agentCols.has("agent");
    const joinProjects =
      tables.projects === "ok" &&
      contextCols.has("folder") &&
      projectCols.has("folder") &&
      projectCols.has("project");

    if (tables.agents === "ok" && !joinAgents) tables.agents = "unavailable";
    if (tables.projects === "ok" && !joinProjects) tables.projects = "unavailable";

    const avail: MetricAvailability = {
      has: (col) => usageCols.has(col),
      hasCache:
        usageCols.has("cache_read") &&
        usageCols.has("cache_write") &&
        usageCols.has("cache_write_hour"),
      hasTotalTokens:
        usageCols.has("input") &&
        usageCols.has("cache_read") &&
        usageCols.has("cache_write") &&
        usageCols.has("cache_write_hour") &&
        usageCols.has("output"),
      canEstimateCost:
        usageCols.has("input") &&
        usageCols.has("cache_read") &&
        usageCols.has("cache_write") &&
        usageCols.has("cache_write_hour") &&
        usageCols.has("output") &&
        usageCols.has("requests") &&
        usageCols.has("reported") &&
        contextCols.has("model"),
      hasPriceTable: priceTable.status === "ok",
    };

    const latestDbRow = db.prepare("SELECT MAX(slot) AS max_slot FROM usage").get() as
      | { max_slot: number | null }
      | undefined;
    const latestDbRecordedAt =
      typeof latestDbRow?.max_slot === "number"
        ? isoFromSeconds(latestDbRow.max_slot * SLOT_SECS)
        : null;

    const colOrZero = (col: UsageMetricCol) => (usageCols.has(col) ? `MAX(u.${col}, 0)` : "0");
    const ctxText = (col: string) => (contextCols.has(col) ? `c.${col}` : "''");
    const ctxBool = (col: string) => (contextCols.has(col) ? `c.${col}` : "0");
    const sizeClassExpr = usageCols.has("size_class") ? "u.size_class" : "0";
    const agentIdExpr = joinAgents ? "a.agent" : "''";
    const agentTitleExpr = joinAgents && agentCols.has("title") ? "a.title" : "''";
    const projectExpr = joinProjects ? "p.project" : "''";

    const selectCols = [
      "u.slot AS slot",
      `${sizeClassExpr} AS size_class`,
      `${ctxText("provider")} AS provider`,
      `${ctxText("vendor")} AS vendor`,
      `${ctxText("model")} AS model`,
      `${ctxText("effort")} AS effort`,
      `${ctxText("session")} AS session`,
      `${ctxText("folder")} AS folder`,
      `${ctxBool("fast")} AS fast`,
      `${ctxBool("us_only")} AS us_only`,
      `${agentIdExpr} AS agent_id`,
      `${agentTitleExpr} AS agent_title`,
      `${projectExpr} AS project_name`,
      `${colOrZero("input")} AS input`,
      `${colOrZero("cache_read")} AS cache_read`,
      `${colOrZero("cache_write")} AS cache_write`,
      `${colOrZero("cache_write_hour")} AS cache_write_hour`,
      `${colOrZero("output")} AS output`,
      `${colOrZero("reasoning")} AS reasoning`,
      `${colOrZero("requests")} AS requests`,
      `${colOrZero("searches")} AS searches`,
      `${colOrZero("reported")} AS reported`,
      `${colOrZero("added")} AS added`,
      `${colOrZero("removed")} AS removed`,
      `${colOrZero("edits")} AS edits`,
    ];

    const joins: string[] = ["INNER JOIN contexts c ON c.id = u.context"];
    if (joinAgents) joins.push("LEFT JOIN agents a ON a.session = c.session");
    if (joinProjects) joins.push("LEFT JOIN projects p ON p.folder = c.folder");

    const where: string[] = [];
    const params: Array<string | number> = [];

    if (
      (groupBy === "model" && !contextCols.has("model")) ||
      (groupBy === "effort" && !contextCols.has("effort")) ||
      (groupBy === "provider" && !contextCols.has("provider")) ||
      (groupBy === "project" && !joinProjects && !contextCols.has("folder")) ||
      (groupBy === "agent" && !joinAgents && !contextCols.has("session"))
    ) {
      return unavailableResult({
        reason: `Statistics database schema is missing columns required for groupBy "${groupBy}".`,
        dbPath,
        groupBy,
        range,
        sinceIso,
        untilIso,
        filters,
        queriedAt,
        dbModifiedAt,
        tables,
        priceTable: priceMeta,
        limit,
        offset,
      });
    }

    if (
      (filters.provider !== null && !contextCols.has("provider")) ||
      (filters.model !== null && !contextCols.has("model")) ||
      (filters.effort !== null && !contextCols.has("effort")) ||
      (filters.project !== null && !joinProjects && !contextCols.has("folder")) ||
      (filters.agent !== null && !joinAgents && !contextCols.has("session"))
    ) {
      return unavailableResult({
        reason: "Statistics database schema is missing columns required for the requested filter.",
        dbPath,
        groupBy,
        range,
        sinceIso,
        untilIso,
        filters,
        queriedAt,
        dbModifiedAt,
        tables,
        priceTable: priceMeta,
        limit,
        offset,
      });
    }

    if (startSec !== null) {
      where.push("u.slot >= ?");
      params.push(Math.floor(startSec / SLOT_SECS));
    }
    if (endSec !== null) {
      where.push("u.slot <= ?");
      params.push(Math.floor(endSec / SLOT_SECS));
    }
    if (filters.provider !== null) {
      where.push("c.provider = ?");
      params.push(filters.provider);
    }
    if (filters.model !== null) {
      where.push("c.model = ?");
      params.push(filters.model);
    }
    if (filters.effort !== null) {
      where.push("c.effort = ?");
      params.push(filters.effort);
    }
    if (filters.project !== null) {
      if (joinProjects) {
        where.push("(COALESCE(NULLIF(p.project, ''), NULLIF(c.folder, ''), 'unknown') = ? OR c.folder = ?)");
        params.push(filters.project, filters.project);
      } else {
        where.push("COALESCE(NULLIF(c.folder, ''), 'unknown') = ?");
        params.push(filters.project);
      }
    }
    if (filters.agent !== null) {
      if (joinAgents) {
        where.push("(a.agent = ? OR c.session = ?)");
        params.push(filters.agent, filters.agent);
      } else {
        where.push("c.session = ?");
        params.push(filters.agent);
      }
    }

    const sql =
      `SELECT ${selectCols.join(", ")} FROM usage u ${joins.join(" ")}` +
      (where.length > 0 ? ` WHERE ${where.join(" AND ")}` : "") +
      " ORDER BY u.slot ASC";

    const rows = db.prepare(sql).all(...params) as Array<Record<string, unknown>>;
    const priceCache = new Map<string, ModelPrice | null>();
    const getPrice = (vendor: string, model: string, fast: boolean): ModelPrice | null => {
      const cacheKey = `${vendor}\0${model}\0${fast ? 1 : 0}`;
      if (priceCache.has(cacheKey)) return priceCache.get(cacheKey)!;
      const found = findModelPrice(priceTable, vendor, model, fast);
      priceCache.set(cacheKey, found);
      return found;
    };

    const totalAcc = newAccumulator("total", null, null);
    const groupMap = new Map<string, Accumulator>();
    let earliestSlot: number | null = null;
    let latestSlot: number | null = null;

    for (const row of rows) {
      const slot = toFiniteNumber(row.slot);
      if (earliestSlot === null || slot < earliestSlot) earliestSlot = slot;
      if (latestSlot === null || slot > latestSlot) latestSlot = slot;

      const provider = typeof row.provider === "string" ? row.provider : "";
      const vendor = typeof row.vendor === "string" ? row.vendor : "";
      const model = typeof row.model === "string" ? row.model : "";
      const effort = typeof row.effort === "string" ? row.effort : "";
      const session = typeof row.session === "string" ? row.session : "";
      const folder = typeof row.folder === "string" ? row.folder : "";
      const agentId = typeof row.agent_id === "string" && row.agent_id ? row.agent_id : null;
      const agentTitle = typeof row.agent_title === "string" && row.agent_title ? row.agent_title : null;
      const projectName = typeof row.project_name === "string" && row.project_name ? row.project_name : null;
      const fast = Number(row.fast) !== 0;
      const usOnly = Number(row.us_only) !== 0;
      const sizeClass = Math.max(0, Math.floor(toFiniteNumber(row.size_class)));

      const inputTokens = toFiniteNumber(row.input);
      const cacheRead = toFiniteNumber(row.cache_read);
      const cacheWrite = toFiniteNumber(row.cache_write);
      const cacheWriteHour = toFiniteNumber(row.cache_write_hour);
      const outputTokens = toFiniteNumber(row.output);
      const reasoning = toFiniteNumber(row.reasoning);
      const requests = toFiniteNumber(row.requests);
      const searches = toFiniteNumber(row.searches);
      const reported = toFiniteNumber(row.reported);
      const added = toFiniteNumber(row.added);
      const removed = toFiniteNumber(row.removed);
      const edits = toFiniteNumber(row.edits);

      let key = "unknown";
      let label: string | null = null;
      let groupAgentId: string | null = null;
      switch (groupBy) {
        case "project":
          key = projectName || folder || "unknown";
          break;
        case "model":
          key = model || "unknown";
          break;
        case "effort":
          key = effort || "unknown";
          break;
        case "provider":
          key = provider || "unknown";
          break;
        case "agent":
          key = agentId || session || "unknown";
          label = agentTitle;
          groupAgentId = agentId;
          break;
        case "day":
          key = isoFromSeconds(slot * SLOT_SECS).slice(0, 10);
          break;
      }

      let group = groupMap.get(key);
      if (!group) {
        group = newAccumulator(key, label, groupAgentId);
        groupMap.set(key, group);
      } else if (groupBy === "agent") {
        if (agentTitle) group.label = agentTitle;
        if (agentId && !group.agentId) group.agentId = agentId;
      }

      const rowCostInput: RowCostInput = {
        input: inputTokens,
        cacheRead,
        cacheWrite,
        cacheWriteHour,
        output: outputTokens,
        searches,
        reported,
        requests,
        sizeClass,
        usOnly,
      };
      const price = avail.hasPriceTable && avail.canEstimateCost ? getPrice(vendor, model, fast) : null;
      let rowEst = 0;
      let rowSaved = 0;
      let isPriced = false;
      let isReportedUnpriced = false;
      let rowUnpricedRequests = 0;
      if (avail.hasPriceTable && avail.canEstimateCost) {
        if (price) {
          const computed = computeRowDollars(price, rowCostInput);
          rowEst = computed.total;
          rowSaved = computed.saved;
          isPriced = true;
        } else if (reported > 0) {
          rowEst = reported / 1_000_000;
          isReportedUnpriced = true;
        } else {
          rowUnpricedRequests = requests;
        }
      }

      const sessionKey = session ? `${provider}\0${session}` : "";
      for (const target of [totalAcc, group]) {
        target.input += inputTokens;
        target.cacheRead += cacheRead;
        target.cacheWrite += cacheWrite;
        target.cacheWriteHour += cacheWriteHour;
        target.output += outputTokens;
        target.reasoning += reasoning;
        target.requests += requests;
        target.searches += searches;
        target.reported += reported;
        target.added += added;
        target.removed += removed;
        target.edits += edits;
        target.estimatedUsd += rowEst;
        target.savedUsd += rowSaved;
        if (isPriced) target.pricedRows += 1;
        if (isReportedUnpriced) target.reportedUnpricedRows += 1;
        target.unpricedRequests += rowUnpricedRequests;
        if (sessionKey) target.sessions.add(sessionKey);
        if (target.latestSlot === null || slot > target.latestSlot) target.latestSlot = slot;
      }
    }

    const allGroups = [...groupMap.values()].map((acc) => {
      const metrics = finalizeMetrics(acc, avail);
      const entry: StatisticsResult["groups"][number] = {
        key: acc.key,
        label: acc.label,
        ...(groupBy === "agent" ? { agentId: acc.agentId } : {}),
        ...metrics,
        latestRecordedAt: acc.latestSlot !== null ? isoFromSeconds(acc.latestSlot * SLOT_SECS) : null,
      };
      return entry;
    });

    if (groupBy === "day") {
      allGroups.sort((a, b) => b.key.localeCompare(a.key));
    } else {
      allGroups.sort((a, b) => {
        const byCost = compareMetricDesc(a.cost.estimatedUsd, b.cost.estimatedUsd);
        if (byCost !== 0) return byCost;
        const byTokens = compareMetricDesc(a.tokens.total, b.tokens.total);
        if (byTokens !== 0) return byTokens;
        const byRequests = compareMetricDesc(a.requests, b.requests);
        if (byRequests !== 0) return byRequests;
        return a.key.localeCompare(b.key);
      });
    }

    const totalGroups = allGroups.length;
    const pagedGroups = allGroups.slice(offset, offset + limit);
    const hasMore = offset + pagedGroups.length < totalGroups;

    return {
      ok: true,
      status: "ok",
      reason: null,
      dbPath,
      groupBy,
      filters,
      timestamps: {
        queriedAt,
        dbModifiedAt,
        earliestRecordedAt: earliestSlot !== null ? isoFromSeconds(earliestSlot * SLOT_SECS) : null,
        latestRecordedAt: latestSlot !== null ? isoFromSeconds(latestSlot * SLOT_SECS) : null,
        latestDbRecordedAt,
        window: {
          range,
          since: sinceIso,
          until: untilIso,
          slotSeconds: SLOT_SECS,
          timezone: "UTC",
        },
      },
      tables,
      priceTable: priceMeta,
      totals: finalizeMetrics(totalAcc, avail),
      groups: pagedGroups,
      total: totalGroups,
      limit,
      offset,
      hasMore,
    };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    const lower = message.toLowerCase();
    const reason = lower.includes("not a database") || lower.includes("malformed")
      ? "Statistics database is corrupt or unreadable."
      : lower.includes("permission") || lower.includes("readonly") || lower.includes("unable to open")
        ? "Statistics database could not be opened read-only."
        : "Statistics database could not be queried.";
    return unavailableResult({
      reason,
      dbPath,
      groupBy,
      range,
      sinceIso,
      untilIso,
      filters,
      queriedAt,
      dbModifiedAt,
      tables: emptyTables,
      priceTable: priceMeta,
      limit,
      offset,
    });
  } finally {
    db?.close();
  }
}
