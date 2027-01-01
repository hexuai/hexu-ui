import { open } from "node:fs/promises";
import path from "node:path";
import { z } from "zod";
import type { PluginHandlerContext } from "@getpaseo/plugin/server";
import type { UsageReportEntry } from "@getpaseo/protocol/messages";
import type { UiBridge } from "./actions";
import { resolveHexuUiStateDir } from "./statistics";

type PaseoApi = PluginHandlerContext["paseo"];

export const CACHE_VERSION = 1;
export const BENCHMARKS_FILE = "model-benchmarks.json";
export const MODELS_DEV_URL = "https://models.dev/models.json";
export const MAX_DOWNLOAD_BYTES = 32 * 1024 * 1024;
export const MAX_AGE_DAYS = 7;
export const RETRY_COOLDOWN_MS = 60 * 60 * 1000;
export const DOWNLOAD_TIMEOUT_MS = 20_000;

export const MODEL_ALIASES: Readonly<Record<string, string>> = {
  "gemini-4-helium": "gemini-helium",
};

export const SOURCE_PRIORITY: Readonly<Record<string, number>> = {
  artificial_analysis_api: 4,
  artificial_analysis_public: 3,
  models_dev: 2,
  builtin: 1,
  unknown: 0,
};

export type SourceKind =
  | "artificial_analysis_api"
  | "artificial_analysis_public"
  | "models_dev"
  | "builtin"
  | "unknown";

export interface BenchmarkEntry {
  name: string;
  version: string | null;
  score: number;
  metric: string | null;
  harness: string | null;
  variant: string | null;
  effort: string | null;
  dataset: string | null;
  costPerTask: number | null;
  sourceKind: SourceKind;
  source: string;
  date: string | null;
}

export interface OverallIntelligence {
  score: number;
  version: string | null;
  effort: string | null;
  sourceKind: SourceKind;
  source: string;
  attribution: string | null;
  date: string | null;
}

export interface ModelBenchmarkRecord {
  id: string;
  name: string | null;
  benchmarks: BenchmarkEntry[];
  overallIntelligence: OverallIntelligence | null;
}

export interface SavedBenchmarksFile {
  version: 1;
  source: string;
  date: string;
  fetchedAt?: string | null;
  models: Record<string, ModelBenchmarkRecord>;
}

const sourceKindSchema = z
  .enum([
    "artificial_analysis_api",
    "artificial_analysis_public",
    "models_dev",
    "builtin",
    "unknown",
  ])
  .catch("unknown");

const benchmarkEntrySchema = z.object({
  name: z.string().min(1),
  version: z.string().nullable().optional().transform((v) => v ?? null),
  score: z.number().finite(),
  metric: z.string().nullable().optional().transform((v) => v ?? null),
  harness: z.string().nullable().optional().transform((v) => v ?? null),
  variant: z.string().nullable().optional().transform((v) => v ?? null),
  effort: z.string().nullable().optional().transform((v) => v ?? null),
  dataset: z.string().nullable().optional().transform((v) => v ?? null),
  costPerTask: z
    .number()
    .finite()
    .nonnegative()
    .nullable()
    .optional()
    .transform((v) => v ?? null),
  sourceKind: sourceKindSchema.default("unknown"),
  source: z.string().min(1),
  date: z.string().nullable().optional().transform((v) => v ?? null),
});

const overallIntelligenceSchema = z.object({
  score: z.number().finite(),
  version: z.string().nullable().optional().transform((v) => v ?? null),
  effort: z.string().nullable().optional().transform((v) => v ?? null),
  sourceKind: sourceKindSchema.default("unknown"),
  source: z.string().min(1),
  attribution: z.string().nullable().optional().transform((v) => v ?? null),
  date: z.string().nullable().optional().transform((v) => v ?? null),
});

const savedFileSchema = z.object({
  version: z.literal(CACHE_VERSION),
  source: z.string().min(1),
  date: z.iso.date(),
  fetchedAt: z.string().nullable().optional(),
  models: z.record(
    z.string(),
    z.object({
      id: z.string(),
      name: z.string().nullable().optional().transform((v) => v ?? null),
      benchmarks: z.array(benchmarkEntrySchema).default([]),
      overallIntelligence: overallIntelligenceSchema
        .nullable()
        .optional()
        .transform((v) => v ?? null),
    }),
  ),
});

const subscriptionSummarySchema = z.object({
  accounts: z.array(
    z.object({
      id: z.string(),
      family: z.string(),
      label: z.string(),
      status: z.string(),
      plan: z.string().nullable(),
      disabled: z.boolean(),
      isDefault: z.boolean(),
      limitedUntil: z.string().nullable(),
      ceilingHit: z.boolean(),
      windows: z.array(
        z.object({
          label: z.string(),
          usedPercent: z.number(),
          resetsAt: z.string().nullable(),
        }),
      ),
    }),
  ),
});

export function withoutModelSuffix(model: string): string {
  const bracketIdx = model.indexOf("[");
  const base = bracketIdx >= 0 ? model.slice(0, bracketIdx) : model;
  const sepIdx = Math.max(base.lastIndexOf("-"), base.lastIndexOf("@"));
  if (sepIdx > 0) {
    const suffix = base.slice(sepIdx + 1);
    if (suffix.length === 8 && /^[0-9]{8}$/.test(suffix)) {
      return base.slice(0, sepIdx);
    }
  }
  return base;
}

export function normalizeModelKey(raw: string): string {
  const trimmed = raw.trim();
  const slashIdx = trimmed.lastIndexOf("/");
  const bare = slashIdx >= 0 ? trimmed.slice(slashIdx + 1) : trimmed;
  const base = withoutModelSuffix(bare);
  const key = base.toLowerCase().replace(/[. _]/g, "-");
  return MODEL_ALIASES[key] ?? key;
}

function nonEmpty(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function normalizeVersion(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  return /^[vV][0-9]/.test(trimmed) ? trimmed.slice(1) : trimmed;
}

function isVersionToken(token: string): boolean {
  const clean = /^[vV][0-9]/.test(token) ? token.slice(1) : token;
  return /^[0-9][0-9.]*$/.test(clean);
}

export function canonicalizeBenchmark(
  rawName: string,
  rawVersion?: string | null,
): { name: string; version: string | null } {
  const collapsed = rawName.replace(/\s+/g, " ").trim();
  const version = normalizeVersion(rawVersion);
  for (const [alias, name] of [
    ["Terminal-Bench-Science", "Terminal-Bench-Science"],
    ["Terminal-Bench Science", "Terminal-Bench-Science"],
    ["Terminal Bench", "Terminal-Bench"],
    ["Terminal-Bench", "Terminal-Bench"],
    ["GDPval-AA", "GDPval-AA"],
  ]) {
    if (collapsed === alias) return { name, version };
    if (!collapsed.startsWith(alias + " ")) continue;
    const suffix = collapsed.slice(alias.length + 1);
    if (!isVersionToken(suffix)) continue;
    const inName = normalizeVersion(suffix);
    return version === null || version === inName
      ? { name, version: inName }
      : { name: collapsed, version: null };
  }
  return { name: collapsed, version };
}

export function extractEffort(variant: string | null | undefined): string | null {
  if (!variant) return null;
  const lower = variant.trim().toLowerCase();
  if (!lower) return null;
  const known = new Set(["none", "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"]);
  for (const part of lower.split(/[;,()]/)) {
    const trimmed = part.trim();
    if (known.has(trimmed)) return trimmed;
    if (trimmed === "extra high" || trimmed === "extra-high" || trimmed === "extra_high") {
      return "xhigh";
    }
    if (trimmed.endsWith(" effort")) {
      const prefix = trimmed.slice(0, -" effort".length).trim();
      if (prefix) {
        return prefix === "extra high" || prefix === "extra-high" || prefix === "extra_high"
          ? "xhigh"
          : prefix;
      }
    }
    const underscore = trimmed.lastIndexOf("_");
    if (underscore >= 0) {
      const suffix = trimmed.slice(underscore + 1);
      if (new Set(["minimal", "low", "medium", "high", "xhigh", "max", "ultra"]).has(suffix)) {
        return suffix;
      }
    }
  }
  return null;
}

export function isCacheStale(date: string, nowMs: number = Date.now()): boolean {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return true;
  const parsed = Date.parse(`${date}T00:00:00Z`);
  if (!Number.isFinite(parsed)) return true;
  const ageDays = (nowMs - parsed) / (24 * 60 * 60 * 1000);
  return ageDays >= MAX_AGE_DAYS;
}

function todayDateString(nowMs: number = Date.now()): string {
  return new Date(nowMs).toISOString().slice(0, 10);
}

export function parseModelsDevJson(
  text: string,
  date: string,
  maxBytes: number = MAX_DOWNLOAD_BYTES,
): SavedBenchmarksFile {
  if (Buffer.byteLength(text, "utf8") > maxBytes) {
    throw new Error("The benchmark list exceeded the maximum download size.");
  }
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    throw new Error("The benchmark list has an unrecognized format.");
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("The benchmark list has an unrecognized format.");
  }
  const models: Record<string, ModelBenchmarkRecord> = Object.create(null);
  for (const [rawKey, value] of Object.entries(raw as Record<string, unknown>)) {
    if (!value || typeof value !== "object" || Array.isArray(value)) continue;
    const item = value as Record<string, unknown>;
    if (!Array.isArray(item.benchmarks) || item.benchmarks.length === 0) continue;
    const modelId = nonEmpty(item.id) ?? rawKey;
    const key = normalizeModelKey(modelId);
    if (!key) continue;

    const entries: BenchmarkEntry[] = [];
    for (const benchRaw of item.benchmarks) {
      if (!benchRaw || typeof benchRaw !== "object" || Array.isArray(benchRaw)) continue;
      const bench = benchRaw as Record<string, unknown>;
      const rawName = nonEmpty(bench.name);
      if (!rawName) continue;
      if (typeof bench.score !== "number" || !Number.isFinite(bench.score)) continue;
      const { name, version } = canonicalizeBenchmark(rawName, nonEmpty(bench.version));
      const variant = nonEmpty(bench.variant);
      entries.push({
        name,
        version,
        score: bench.score,
        metric: nonEmpty(bench.metric),
        harness: nonEmpty(bench.harness),
        variant,
        effort: nonEmpty(bench.effort) ?? extractEffort(variant),
        dataset: nonEmpty(bench.dataset),
        costPerTask: null,
        sourceKind: "models_dev",
        source: nonEmpty(bench.source) ?? MODELS_DEV_URL,
        date: typeof bench.date === "string" && z.iso.date().safeParse(bench.date).success ? bench.date : null,
      });
    }
    if (entries.length === 0) continue;
    const existing = models[key];
    if (existing) {
      existing.benchmarks.push(...entries);
    } else {
      models[key] = {
        id: modelId,
        name: nonEmpty(item.name),
        benchmarks: entries,
        overallIntelligence: null,
      };
    }
  }
  if (Object.keys(models).length === 0) {
    throw new Error("The benchmark list has an unrecognized format.");
  }
  return {
    version: CACHE_VERSION,
    source: "models.dev",
    date,
    fetchedAt: new Date().toISOString(),
    models,
  };
}

export function mergeBenchmarks(
  fresh: SavedBenchmarksFile,
  previous: SavedBenchmarksFile | null,
): SavedBenchmarksFile {
  if (!previous) return fresh;
  const models: Record<string, ModelBenchmarkRecord> = Object.create(null);
  for (const [key, record] of Object.entries(fresh.models)) {
    models[key] = {
      id: record.id,
      name: record.name,
      benchmarks: [...record.benchmarks],
      overallIntelligence: record.overallIntelligence,
    };
  }
  for (const [key, prevRecord] of Object.entries(previous.models)) {
    const target = (models[key] ??= {
      id: prevRecord.id,
      name: prevRecord.name,
      benchmarks: [],
      overallIntelligence: prevRecord.overallIntelligence,
    });
    for (const prevBench of prevRecord.benchmarks) {
      const exists = target.benchmarks.some(
        (b) =>
          b.sourceKind === prevBench.sourceKind &&
          b.name === prevBench.name &&
          b.version === prevBench.version &&
          b.harness === prevBench.harness &&
          b.variant === prevBench.variant &&
          b.effort === prevBench.effort &&
          b.metric === prevBench.metric &&
          b.dataset === prevBench.dataset &&
          b.source === prevBench.source,
      );
      if (!exists) target.benchmarks.push(prevBench);
    }
    if (!target.overallIntelligence && prevRecord.overallIntelligence) {
      target.overallIntelligence = prevRecord.overallIntelligence;
    }
  }
  return {
    version: CACHE_VERSION,
    source: fresh.source,
    date: fresh.date,
    fetchedAt: fresh.fetchedAt ?? previous.fetchedAt ?? null,
    models,
  };
}

async function readResponseWithLimit(response: Response, maxBytes: number): Promise<string> {
  const contentLength = Number(response.headers.get("content-length") ?? "");
  if (Number.isFinite(contentLength) && contentLength > maxBytes) {
    throw new Error("The benchmark list exceeded the maximum download size.");
  }
  if (!response.body) {
    const text = await response.text();
    if (Buffer.byteLength(text, "utf8") > maxBytes) {
      throw new Error("The benchmark list exceeded the maximum download size.");
    }
    return text;
  }
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value) continue;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel().catch(() => {});
        throw new Error("The benchmark list exceeded the maximum download size.");
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  const merged = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return new TextDecoder("utf-8").decode(merged);
}

export type BenchmarkFetcher = (url: string, signal: AbortSignal) => Promise<Response>;

export interface BenchmarkLoadOptions {
  cacheDir?: string | null;
  fetcher?: BenchmarkFetcher;
  disableNetwork?: boolean;
  maxBytes?: number;
  nowMs?: number;
  signal?: AbortSignal;
}

export interface LoadedBenchmarks {
  cache: SavedBenchmarksFile | null;
  status: "fresh" | "stale" | "unavailable";
  stale: boolean;
  source: string;
  date: string | null;
  fetchedAt: string | null;
  warning: string | null;
}

let lastAttempt: number | undefined;
let memoryCache: SavedBenchmarksFile | null = null;

export function resetBenchmarkCooldowns(): void {
  lastAttempt = undefined;
  memoryCache = null;
}

export async function readCachedBenchmarks(cacheDir: string): Promise<SavedBenchmarksFile | null> {
  try {
    const file = await open(path.join(cacheDir, BENCHMARKS_FILE), "r");
    let raw: string;
    try {
      const { size } = await file.stat();
      if (size > MAX_DOWNLOAD_BYTES) return null;
      raw = await file.readFile("utf8");
    } finally {
      await file.close();
    }
    const parsed = savedFileSchema.safeParse(JSON.parse(raw));
    if (!parsed.success) return null;
    if (Object.keys(parsed.data.models).length === 0) return null;
    return {
      version: parsed.data.version,
      source: parsed.data.source,
      date: parsed.data.date,
      fetchedAt: parsed.data.fetchedAt ?? null,
      models: parsed.data.models,
    };
  } catch {
    return null;
  }
}

export async function loadOrRefreshBenchmarks(
  options: BenchmarkLoadOptions = {},
): Promise<LoadedBenchmarks> {
  const nowMs = options.nowMs ?? Date.now();
  const cacheDir = options.cacheDir === undefined ? resolveHexuUiStateDir() : options.cacheDir;
  const maxBytes = options.maxBytes ?? MAX_DOWNLOAD_BYTES;
  const disableNetwork = options.disableNetwork === true || process.env.NODE_ENV === "test";

  const disk = cacheDir ? await readCachedBenchmarks(cacheDir) : null;
  const cached: SavedBenchmarksFile | null = disk && (!memoryCache || disk.date >= memoryCache.date)
    ? disk
    : memoryCache;
  const stale = cached ? isCacheStale(cached.date, nowMs) : true;
  const cooldownActive =
    lastAttempt !== undefined && nowMs - lastAttempt < RETRY_COOLDOWN_MS;

  let warning: string | null = null;
  let active = cached;
  let activeStale = stale;

  const canFetch = !disableNetwork || typeof options.fetcher === "function";
  if (stale && canFetch && !cooldownActive) {
    lastAttempt = nowMs;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), DOWNLOAD_TIMEOUT_MS);
    const onAbort = () => controller.abort();
    options.signal?.addEventListener("abort", onAbort, { once: true });
    if (options.signal?.aborted) controller.abort();
    try {
      const fetcher = options.fetcher ?? ((url, signal) => fetch(url, { signal, redirect: "error" }));
      const response = await fetcher(MODELS_DEV_URL, controller.signal);
      if (!response.ok) {
        throw new Error(`HTTP ${response.status}`);
      }
      const text = await readResponseWithLimit(response, maxBytes);
      const parsed = parseModelsDevJson(text, todayDateString(nowMs), maxBytes);
      const merged = mergeBenchmarks(parsed, cached);
      merged.fetchedAt = new Date(nowMs).toISOString();
      memoryCache = merged;
      active = merged;
      activeStale = false;
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      warning = cached
        ? `Could not refresh models.dev/models.json (${detail}); using cached copy from ${cached.date}.`
        : `Could not fetch models.dev/models.json (${detail}); benchmark scores are unavailable.`;
    } finally {
      clearTimeout(timer);
      options.signal?.removeEventListener("abort", onAbort);
    }
  } else if (stale && cached && cooldownActive) {
    warning = `Using cached benchmarks from ${cached.date} (retry cooldown active).`;
  }

  if (!active) {
    return {
      cache: null,
      status: "unavailable",
      stale: true,
      source: "none",
      date: null,
      fetchedAt: null,
      warning: warning ?? "No benchmark cache available.",
    };
  }
  return {
    cache: active,
    status: activeStale ? "stale" : "fresh",
    stale: activeStale,
    source: active.source,
    date: active.date,
    fetchedAt: active.fetchedAt ?? null,
    warning,
  };
}

export interface ModelBenchmarksQuery {
  provider?: string;
  query?: string;
  benchmark?: string;
  version?: string;
  sortBy?: "name" | "score" | "cost" | "quota";
  limit?: number;
}

interface QuotaInfo {
  accountId: string;
  isDefault: boolean;
  label: string;
  family: string;
  plan: string | null;
  status: string;
  limitedUntil: string | null;
  ceilingHit: boolean;
  minRemainingPercent: number | null;
  windows: Array<{
    label: string;
    usedPercent: number;
    remainingPercent: number;
    resetsAt: string | null;
  }>;
}

function matchQuota(
  accounts: readonly QuotaInfo[],
  provider: string,
): QuotaInfo | null {
  const family = provider.trim().toLowerCase();
  const candidates = accounts.filter((a) => a.family.toLowerCase() === family && a.status !== "disabled");
  if (candidates.length === 1) return candidates[0];
  const defaults = candidates.filter((a) => a.isDefault);
  return defaults.length === 1 ? defaults[0] : null;
}

function bestEntryForSort(entries: readonly BenchmarkEntry[]): BenchmarkEntry | null {
  let best: BenchmarkEntry | null = null;
  for (const entry of entries) {
    if (!best) {
      best = entry;
      continue;
    }
    const prioDiff = (SOURCE_PRIORITY[entry.sourceKind] ?? 0) - (SOURCE_PRIORITY[best.sourceKind] ?? 0);
    if (prioDiff > 0 || (prioDiff === 0 && entry.score > best.score)) {
      best = entry;
    }
  }
  return best;
}

export async function queryModelBenchmarks(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: ModelBenchmarksQuery = {},
  loadOptions: BenchmarkLoadOptions = {},
): Promise<Record<string, unknown>> {
  const limit = Math.max(1, Math.min(200, input.limit ?? 50));
  const [loaded, providersRes, usageRes, quotaRes] = await Promise.all([
    loadOrRefreshBenchmarks(loadOptions),
    paseo.providers.listAvailable().catch(() => null),
    paseo.usage?.list({ forceRefresh: false }).catch(() => null),
    bridge.request("subscriptions", { action: "usage" }).catch(() => ({ ok: false, data: undefined })),
  ]);

  let quotaStatus = "unavailable";
  const accounts: QuotaInfo[] = [];
  if (quotaRes.ok) {
    const parsedQuota = subscriptionSummarySchema.safeParse(quotaRes.data);
    if (parsedQuota.success) {
      quotaStatus = "live";
      for (const account of parsedQuota.data.accounts) {
        if (account.disabled) continue;
        const windows = account.windows.map((w) => ({
          label: w.label,
          usedPercent: w.usedPercent,
          remainingPercent: Math.max(0, Math.min(100, Math.round((100 - w.usedPercent) * 10) / 10)),
          resetsAt: w.resetsAt,
        }));
        const minRemaining =
          windows.length > 0
            ? Math.min(...windows.map((w) => w.remainingPercent))
            : null;
        accounts.push({
          accountId: account.id,
          isDefault: account.isDefault,
          label: account.label,
          family: account.family,
          plan: account.plan,
          status: account.status,
          limitedUntil: account.limitedUntil,
          ceilingHit: account.ceilingHit,
          minRemainingPercent: minRemaining,
          windows,
        });
      }
    } else {
      quotaStatus = "unavailable (invalid subscription summary)";
    }
  }

  const reports: UsageReportEntry[] = usageRes?.reports ?? [];
  if (reports.some((entry) => entry.report.status === "available")) quotaStatus = "live";

  const rawProviders =
    (providersRes as { providers?: Array<Record<string, unknown>> } | null)?.providers ?? [];
  const providerFilter = input.provider?.trim().toLowerCase() ?? "";
  const queryFilter = input.query?.trim().toLowerCase() ?? "";

  const benchFilter = input.benchmark
    ? canonicalizeBenchmark(input.benchmark, input.version ?? null)
    : null;
  const explicitVersion = input.version ? normalizeVersion(input.version) : null;
  const filterName = benchFilter?.name ?? null;
  const filterVersion = benchFilter ? benchFilter.version : explicitVersion;

  if ((input.sortBy === "score" || input.sortBy === "cost") && (!filterName || filterVersion === null)) {
    return {
      ok: false,
      error:
        "Sorting by score or cost requires both benchmark and version.",
      cache: {
        status: loaded.status,
        source: loaded.source,
        date: loaded.date,
        fetchedAt: loaded.fetchedAt,
        stale: loaded.stale,
        warning: loaded.warning,
      },
      quotaStatus,
      models: [],
    };
  }

  const rows: Array<{
    provider: string;
    modelId: string;
    label: string;
    matchedKey: string;
    score: number | null;
    scoreStatus: "measured" | "unknown";
    costPerTask: number | null;
    remainingQuotaPercent: number | null;
    quota: QuotaInfo | null;
    daemonQuotas: unknown[];
    source: string | null;
    date: string | null;
    overallIntelligence: OverallIntelligence | null;
    benchmarks: BenchmarkEntry[];
  }> = [];

  for (const prov of rawProviders) {
    const providerId =
      typeof prov.provider === "string"
        ? prov.provider
        : typeof prov.id === "string"
          ? prov.id
          : "";
    if (!providerId || prov.available === false) continue;
    if (providerFilter && !providerId.toLowerCase().includes(providerFilter)) continue;

    let models: Array<{ id: string; label: string }> = [];
    if (typeof paseo.providers?.listModels === "function") {
      try {
        const listed = await paseo.providers.listModels(providerId as never);
        const list: unknown[] = Array.isArray(listed?.models) ? listed.models : [];
        models = list
          .filter((m): m is Record<string, unknown> => Boolean(m && typeof m === "object"))
          .filter((m) => m.isSelectable !== false)
          .map((m) => ({
            id: typeof m.id === "string" ? m.id : "",
            label: typeof m.label === "string" ? m.label : typeof m.name === "string" ? m.name : "",
          }))
          .filter((m) => m.id.length > 0);
      } catch {
        models = [];
      }
    }
    if (models.length === 0 && Array.isArray(prov.models)) {
      models = (prov.models as Array<Record<string, unknown>>)
        .filter((m) => m && typeof m === "object" && m.isSelectable !== false)
        .map((m) => ({
          id: typeof m.id === "string" ? m.id : "",
          label: typeof m.label === "string" ? m.label : typeof m.name === "string" ? m.name : "",
        }))
        .filter((m) => m.id.length > 0);
    }

    const quota = matchQuota(accounts, providerId);
    const daemonQuotas = reports.flatMap((entry) => {
      if (!entry.providerInstances?.some(({ id }) => id === providerId)
          || entry.report.status !== "available") return [];
      const windows = entry.report.windows.flatMap((window) => {
        const remaining = window.remainingPct ?? (window.usedPct == null ? null : 100 - window.usedPct);
        if (remaining == null || !Number.isFinite(remaining) || remaining < 0 || remaining > 100) return [];
        return [{ label: window.label, remainingPercent: remaining, resetsAt: window.resetsAt ?? null }];
      });
      if (windows.length === 0) return [];
      return [{
        source: entry.sourceLabel,
        date: entry.report.observedAt ?? entry.fetchedAt ?? null,
        windows,
        remainingPercent: Math.min(...windows.map((window) => window.remainingPercent)),
      }];
    });
    for (const model of models) {
      if (
        queryFilter &&
        !`${providerId}/${model.id} ${model.label}`.toLowerCase().includes(queryFilter)
      ) {
        continue;
      }
      const key = normalizeModelKey(model.id);
      const labelKey = model.label ? normalizeModelKey(model.label) : "";
      const record: ModelBenchmarkRecord | null =
        (loaded.cache && Object.hasOwn(loaded.cache.models, key) ? loaded.cache.models[key] : null) ??
        (loaded.cache && Object.hasOwn(loaded.cache.models, labelKey) ? loaded.cache.models[labelKey] : null) ??
        null;

      const filteredBenchmarks = (record?.benchmarks ?? []).filter((entry) => {
        if (filterName && entry.name.toLowerCase() !== filterName.toLowerCase()) return false;
        if (filterVersion !== null && entry.version !== filterVersion) return false;
        return true;
      });

      const primary =
        filterName && filterVersion !== null
          ? bestEntryForSort(filteredBenchmarks)
          : null;
      rows.push({
        provider: providerId,
        modelId: model.id,
        label: model.label || model.id,
        matchedKey: key,
        score: primary ? primary.score : null,
        scoreStatus: primary ? "measured" : "unknown",
        costPerTask: primary?.costPerTask ?? null,
        source: primary?.source ?? null,
        date: primary?.date ?? null,
        remainingQuotaPercent: quota?.minRemainingPercent
          ?? (daemonQuotas.length === 1 ? daemonQuotas[0].remainingPercent : null),
        quota,
        daemonQuotas,
        overallIntelligence: record?.overallIntelligence ?? null,
        benchmarks: filteredBenchmarks,
      });
    }
  }

  const sortBy = input.sortBy ?? (filterName && filterVersion !== null ? "score" : "name");
  rows.sort((a, b) => {
    if (sortBy === "score") {
      if (a.score === null && b.score !== null) return 1;
      if (a.score !== null && b.score === null) return -1;
      if (a.score !== null && b.score !== null && a.score !== b.score) {
        return b.score - a.score;
      }
    } else if (sortBy === "cost") {
      if (a.costPerTask === null && b.costPerTask !== null) return 1;
      if (a.costPerTask !== null && b.costPerTask === null) return -1;
      if (a.costPerTask !== null && b.costPerTask !== null && a.costPerTask !== b.costPerTask) {
        return a.costPerTask - b.costPerTask;
      }
    } else if (sortBy === "quota") {
      if (a.remainingQuotaPercent === null && b.remainingQuotaPercent !== null) return 1;
      if (a.remainingQuotaPercent !== null && b.remainingQuotaPercent === null) return -1;
      if (
        a.remainingQuotaPercent !== null &&
        b.remainingQuotaPercent !== null &&
        a.remainingQuotaPercent !== b.remainingQuotaPercent
      ) {
        return b.remainingQuotaPercent - a.remainingQuotaPercent;
      }
    }
    return `${a.provider}/${a.modelId}`.localeCompare(`${b.provider}/${b.modelId}`);
  });

  return {
    ok: true,
    readOnly: true,
    filter: {
      provider: input.provider ?? null,
      query: input.query ?? null,
      benchmark: filterName,
      version: filterVersion,
      sortBy,
    },
    cache: {
      status: loaded.status,
      source: loaded.source,
      date: loaded.date,
      fetchedAt: loaded.fetchedAt,
      stale: loaded.stale,
      warning: loaded.warning,
    },
    quotaStatus,
    totalModels: rows.length,
    models: rows.slice(0, limit),
  };
}
