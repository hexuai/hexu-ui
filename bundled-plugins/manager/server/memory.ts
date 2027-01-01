import { randomUUID } from "node:crypto";
import { chmod, mkdir, open, readFile, rename, unlink } from "node:fs/promises";
import path from "node:path";
import { z } from "zod";
import {
  memoryCategorySchema,
  memoryEntrySchema,
  type MemoryCategory,
  type MemoryEntry,
} from "../shared/contracts";
import type { PaseoApi } from "./context";
import type { PluginRpcCaller } from "./plugin-summaries";

export const MAX_MEMORY_ENTRIES = 200;
export const OPEN_REQUESTS_KEY = "open-requests";
export const MEMORY_SUMMARY_OPEN_REQUESTS_MAX_CHARS = 4000;
export const MEMORY_SUMMARY_NOTE_MAX_CHARS = 500;
export const MEMORY_SUMMARY_CUT_MARKER = "… (cut, use manager_memory_recall)";
export const MEMORY_SUMMARY_TOTAL_MAX_CHARS = 8000;

export const DEFAULT_MEMORY_BACKEND_ID = "json";
export const MEMORY_BACKEND_ENV = "PASEO_MANAGER_MEMORY_BACKEND";
export const PLUGIN_MEMORY_DEFAULT_TIMEOUT_MS = 5_000;

const PLUGIN_ID_RE = /^[a-z0-9][a-z0-9._-]{0,127}$/i;
const IS_WIN = process.platform === "win32";

export interface MemoryRememberInput {
  key: string;
  value: string;
  category?: MemoryCategory;
  tags?: readonly string[];
  source?: string;
}

export interface MemoryRememberResult {
  entry: MemoryEntry;
  totalCount: number;
  evictedKeys: string[];
}

export interface MemoryRecallInput {
  query?: string;
  category?: MemoryCategory;
  tags?: readonly string[];
  limit?: number;
}

export interface MemoryRecallMatch {
  entry: MemoryEntry;
  score: number;
}

export interface MemoryRecallResult {
  matches: MemoryRecallMatch[];
  totalCount: number;
}

export interface MemoryListInput {
  category?: MemoryCategory;
  limit?: number;
}

export interface MemoryListResult {
  entries: MemoryEntry[];
  totalCount: number;
}

export interface MemoryForgetResult {
  removed: boolean;
  key: string;
  totalCount: number;
}

export interface MemorySummaryOptions {
  maxTotalChars?: number;
}

/**
 * Pluggable storage and retrieval contract for Manager memory.
 *
 * Implementations back `manager_memory_{remember,recall,list,forget}`, the
 * `manager.memory.*` RPCs, and the Manager system prompt memory summary.
 */
export interface MemoryBackend {
  /** Stable identifier for this backend (e.g. `"json"` or `"plugin:mem0"`). */
  readonly id: string;
  /** Human-readable backend label. */
  readonly label: string;
  /** Monotonic revision counter incremented on writes so UI clients can refresh. */
  getRevision(): number;
  /** Total number of stored memories. */
  count(): Promise<number>;
  /** Store or update a memory entry by key. */
  remember(input: MemoryRememberInput, now?: () => string): Promise<MemoryRememberResult>;
  /** Search memories by query, category, and/or tags. */
  recall(input: MemoryRecallInput): Promise<MemoryRecallResult>;
  /** List memories, optionally filtered by category. */
  list(input?: MemoryListInput): Promise<MemoryListResult>;
  /** Remove a memory by key. */
  forget(key: string): Promise<MemoryForgetResult>;
  /**
   * Optional custom summary formatter for the Manager system prompt.
   * When omitted, Manager formats entries from `list()` via `formatMemorySummary`.
   */
  buildSummary?(limit?: number, options?: MemorySummaryOptions): Promise<string[]>;
  /** Optional cleanup hook invoked when Manager shuts down. */
  dispose?(): Promise<void> | void;
}

export interface MemoryBackendFactoryContext {
  dataDir: string;
  maxMemories?: number;
  paseo?: PaseoApi;
  rpcCaller?: PluginRpcCaller | null;
  timeoutMs?: number;
}

export type MemoryBackendFactory = (ctx: MemoryBackendFactoryContext) => MemoryBackend;

function normalizeLineBreaks(text: string): string {
  return text.replace(/\r\n?|\u2028|\u2029/g, "\n");
}

function sanitizeInline(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function truncateValue(value: string, maxChars: number): string {
  if (value.length <= maxChars) return value;
  const keep = Math.max(0, maxChars - MEMORY_SUMMARY_CUT_MARKER.length);
  return `${value.slice(0, keep)}${MEMORY_SUMMARY_CUT_MARKER}`;
}

function formatIndentedBlock(header: string, value: string): string {
  const lines = value.split("\n").map((line) => (line.length > 0 ? `  | ${line}` : "  |"));
  return `${header}\n${lines.join("\n")}`;
}

function formatOpenRequestsEntry(
  header: string,
  rawValue: string,
  maxTotalChars: number,
): string {
  const normalized = normalizeLineBreaks(rawValue);
  const value = truncateValue(normalized, MEMORY_SUMMARY_OPEN_REQUESTS_MAX_CHARS);
  const formatted = formatIndentedBlock(header, value);
  if (formatted.length <= maxTotalChars) {
    return formatted;
  }

  // Many short lines can expand past maxTotalChars once each line is prefixed.
  const lines = formatted.split("\n");
  const kept: string[] = [];
  let len = 0;
  const suffix = `\n  | ${MEMORY_SUMMARY_CUT_MARKER}`;
  for (const line of lines) {
    const addition = (kept.length === 0 ? 0 : 1) + line.length;
    if (len + addition + suffix.length > maxTotalChars) {
      break;
    }
    kept.push(line);
    len += addition;
  }
  if (kept.length === 0) {
    return `${header}${suffix}`.slice(0, maxTotalChars);
  }
  return `${kept.join("\n")}${suffix}`;
}

function formatSummaryTimestamp(raw: string): string {
  const trimmed = sanitizeInline(raw);
  if (!trimmed) return "";
  const ms = Date.parse(trimmed);
  if (Number.isNaN(ms)) return trimmed;
  return `${new Date(ms).toISOString().slice(0, 16).replace("T", " ")}Z`;
}

function formatMemoryHeader(item: MemoryEntry): string {
  const safeCategory = sanitizeInline(item.category);
  const safeKey = sanitizeInline(item.key);
  const safeTags = item.tags.map(sanitizeInline).filter(Boolean);
  const tagText = safeTags.length > 0 ? ` [${safeTags.join(", ")}]` : "";
  const updated = formatSummaryTimestamp(item.updatedAt);
  const created = formatSummaryTimestamp(item.createdAt);
  const metaParts: string[] = [];
  if (updated) metaParts.push(`updated ${updated}`);
  if (created && created !== updated) metaParts.push(`created ${created}`);
  const metaText = metaParts.length > 0 ? ` (${metaParts.join(", ")})` : "";
  return `- (${safeCategory}) ${safeKey}${tagText}${metaText}:`;
}

export function formatMemorySummary(
  entries: readonly MemoryEntry[],
  limit = 12,
  options: MemorySummaryOptions = {},
): string[] {
  const maxTotalChars = options.maxTotalChars ?? MEMORY_SUMMARY_TOTAL_MAX_CHARS;
  if (limit <= 0 || maxTotalChars <= 0 || entries.length === 0) return [];

  const sorted = [...entries].sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  const openRequests = sorted.find((item) => item.key === OPEN_REQUESTS_KEY);
  const others = openRequests
    ? sorted.filter((item) => item.key !== OPEN_REQUESTS_KEY)
    : sorted;

  const result: string[] = [];
  let usedChars = 0;

  if (openRequests) {
    const header = formatMemoryHeader(openRequests);
    const entry = formatOpenRequestsEntry(header, openRequests.value, maxTotalChars);
    result.push(entry);
    usedChars = entry.length;
  }

  for (const item of others) {
    if (result.length >= limit) break;
    const header = formatMemoryHeader(item);
    const compactValue = sanitizeInline(item.value);
    const value = truncateValue(compactValue, MEMORY_SUMMARY_NOTE_MAX_CHARS);
    const entry = `${header} ${value}`;
    const separator = result.length > 0 ? 1 : 0;
    if (usedChars + separator + entry.length > maxTotalChars) {
      break;
    }
    result.push(entry);
    usedChars += separator + entry.length;
  }

  return result;
}

export async function buildMemorySummaryFromBackend(
  backend: MemoryBackend,
  limit = 12,
  options: MemorySummaryOptions = {},
): Promise<string[]> {
  const maxTotalChars = options.maxTotalChars ?? MEMORY_SUMMARY_TOTAL_MAX_CHARS;
  if (limit <= 0 || maxTotalChars <= 0) return [];
  if (typeof backend.buildSummary === "function") {
    return backend.buildSummary(limit, options);
  }
  const { entries } = await backend.list({ limit: MAX_MEMORY_ENTRIES });
  return formatMemorySummary(entries, limit, options);
}

export function cloneMemoryEntry(entry: MemoryEntry): MemoryEntry {
  return {
    key: entry.key,
    value: entry.value,
    category: entry.category,
    tags: [...entry.tags],
    ...(entry.source !== undefined ? { source: entry.source } : {}),
    createdAt: entry.createdAt,
    updatedAt: entry.updatedAt,
  };
}

export function normalizeMemoryKey(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/\s+/g, "_")
    .replace(/[^a-z0-9._:/-]/g, "")
    .slice(0, 160);
}

export function normalizeMemoryTags(tags: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of tags) {
    const clean = raw.trim().toLowerCase().slice(0, 60);
    if (!clean || seen.has(clean)) continue;
    seen.add(clean);
    out.push(clean);
    if (out.length >= 20) break;
  }
  return out;
}

function tokenize(text: string): string[] {
  const parts = text
    .toLowerCase()
    .split(/[^a-z0-9_./-]+/)
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
  const unique: string[] = [];
  const seen = new Set<string>();
  for (const part of parts) {
    if (seen.has(part)) continue;
    seen.add(part);
    unique.push(part);
  }
  return unique;
}

export function scoreMemoryEntry(
  entry: MemoryEntry,
  options: {
    query?: string;
    category?: MemoryCategory;
    tags?: readonly string[];
  },
): number {
  if (options.category && entry.category !== options.category) {
    return 0;
  }

  const wantedTags = normalizeMemoryTags(options.tags ?? []);
  let tagScore = 0;
  if (wantedTags.length > 0) {
    const entryTags = new Set(entry.tags);
    let matchedTags = 0;
    for (const tag of wantedTags) {
      if (entryTags.has(tag)) matchedTags += 1;
    }
    if (matchedTags === 0) return 0;
    tagScore = matchedTags * 25;
  }

  const rawQuery = (options.query ?? "").trim().toLowerCase();
  if (!rawQuery) {
    return 10 + tagScore;
  }

  const keyLower = entry.key.toLowerCase();
  const valueLower = entry.value.toLowerCase();
  const categoryLower = entry.category.toLowerCase();
  const tokens = tokenize(rawQuery);

  let score = tagScore;
  if (keyLower === rawQuery) score += 120;
  else if (keyLower.includes(rawQuery)) score += 60;
  if (valueLower.includes(rawQuery)) score += 40;

  let matchedTokens = 0;
  for (const token of tokens) {
    let tokenHit = false;
    if (keyLower.includes(token)) {
      score += 30;
      tokenHit = true;
    }
    if (entry.tags.some((tag) => tag === token || tag.includes(token))) {
      score += 24;
      tokenHit = true;
    }
    if (categoryLower === token) {
      score += 15;
      tokenHit = true;
    }
    if (valueLower.includes(token)) {
      score += 12;
      tokenHit = true;
    }
    if (tokenHit) matchedTokens += 1;
  }

  if (tokens.length > 0 && matchedTokens === 0) {
    return 0;
  }
  if (tokens.length > 1 && matchedTokens === tokens.length) {
    score += 20;
  }

  return score;
}

export async function writePrivateAtomic(
  dir: string,
  filePath: string,
  data: unknown,
): Promise<void> {
  await writePrivateBytes(dir, filePath, `${JSON.stringify(data, null, 2)}\n`);
}

export async function writePrivateBytes(
  dir: string,
  filePath: string,
  body: string,
): Promise<void> {
  await mkdir(dir, { recursive: true, mode: 0o700 });
  if (!IS_WIN) {
    await chmod(dir, 0o700).catch(() => {});
  }
  const temp = `${filePath}.${randomUUID()}.tmp`;
  try {
    const file = await open(temp, "wx", 0o600);
    try {
      await file.writeFile(body, "utf8");
      await file.sync();
    } finally {
      await file.close();
    }
    await rename(temp, filePath);
    await syncDirectory(dir);
  } catch (error) {
    await unlink(temp).catch(() => {});
    throw error;
  }
}

async function syncDirectory(dir: string): Promise<void> {
  if (IS_WIN) return;
  const handle = await open(dir, "r");
  try {
    await handle.sync();
  } finally {
    await handle.close();
  }
}

export function brokenPath(filePath: string): string {
  return `${filePath}.broken.${Date.now()}-${randomUUID()}`;
}

export async function quarantine(filePath: string): Promise<void> {
  const broken = brokenPath(filePath);
  await rename(filePath, broken);
  if (!IS_WIN) await chmod(broken, 0o600);
  await syncDirectory(path.dirname(filePath));
}

export async function parseStore(filePath: string, raw: string): Promise<unknown> {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    await quarantine(filePath);
    return undefined;
  }
  if (
    parsed &&
    typeof parsed === "object" &&
    "version" in parsed &&
    typeof parsed.version === "number" &&
    parsed.version > 1
  ) {
    throw new Error(`Unsupported store version ${parsed.version} in ${filePath}`);
  }
  return parsed;
}

interface PersistedMemoryFile {
  version: 1;
  entries: MemoryEntry[];
}

const persistedMemorySchema = z.object({
  version: z.literal(1),
  entries: z.array(z.unknown()).default([]),
});

/**
 * Default local JSON file backend storing up to `maxMemories` entries atomically
 * with `0600` permissions in `<dataDir>/memory.json`.
 */
export class JsonMemoryBackend implements MemoryBackend {
  readonly id = DEFAULT_MEMORY_BACKEND_ID;
  readonly label = "Built-in JSON (memory.json)";

  private readonly memoryPath: string;
  private readonly maxMemories: number;
  private memoryCache: MemoryEntry[] | null = null;
  private memoryRevision = 0;
  private queue: Promise<unknown> = Promise.resolve();

  constructor(
    private readonly dataDir: string,
    options: { maxMemories?: number } = {},
  ) {
    this.memoryPath = path.join(dataDir, "memory.json");
    this.maxMemories = Math.max(1, options.maxMemories ?? MAX_MEMORY_ENTRIES);
  }

  getRevision(): number {
    return this.memoryRevision;
  }

  private ordered<T>(run: () => Promise<T>): Promise<T> {
    const next = this.queue.then(run, run);
    this.queue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  private async readMemoriesFromDisk(): Promise<MemoryEntry[]> {
    let raw: string;
    try {
      raw = await readFile(this.memoryPath, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return [];
      }
      throw error;
    }
    const document = await parseStore(this.memoryPath, raw);
    if (document === undefined) return [];
    const parsed = persistedMemorySchema.safeParse(document);
    if (!parsed.success) {
      await quarantine(this.memoryPath);
      return [];
    }
    const entries = parsed.data.entries.flatMap((entry) => {
      const validated = memoryEntrySchema.safeParse(entry);
      return validated.success ? [cloneMemoryEntry(validated.data)] : [];
    });
    if (entries.length !== parsed.data.entries.length) {
      await writePrivateBytes(this.dataDir, brokenPath(this.memoryPath), raw);
    }
    return entries;
  }

  async loadMemories(): Promise<MemoryEntry[]> {
    if (this.memoryCache) return this.memoryCache.map(cloneMemoryEntry);
    return this.ordered(async () => {
      if (this.memoryCache) return this.memoryCache.map(cloneMemoryEntry);
      const loaded = await this.readMemoriesFromDisk();
      this.memoryCache = loaded;
      return loaded.map(cloneMemoryEntry);
    });
  }

  async count(): Promise<number> {
    const entries = await this.loadMemories();
    return entries.length;
  }

  remember(
    input: MemoryRememberInput,
    now: () => string = () => new Date().toISOString(),
  ): Promise<MemoryRememberResult> {
    return this.ordered(async () => {
      const key = normalizeMemoryKey(input.key);
      if (!key) {
        throw new Error("Memory key must contain at least one letter or digit.");
      }
      const value = input.value.trim().slice(0, 4000);
      if (!value) {
        throw new Error("Memory value cannot be empty.");
      }
      const category = memoryCategorySchema.parse(input.category ?? "preference");
      const tags = normalizeMemoryTags(input.tags ?? []);
      const source = input.source?.trim().slice(0, 120) || undefined;
      const timestamp = now();

      const entries = await this.readMemoriesFromDisk();

      const existingIdx = entries.findIndex((item) => item.key === key);
      const createdAt = existingIdx >= 0 ? entries[existingIdx].createdAt : timestamp;
      const nextEntry: MemoryEntry = {
        key,
        value,
        category,
        tags,
        ...(source ? { source } : {}),
        createdAt,
        updatedAt: timestamp,
      };

      if (existingIdx >= 0) {
        entries.splice(existingIdx, 1);
      }
      entries.unshift(nextEntry);

      const evictedKeys: string[] = [];
      if (entries.length > this.maxMemories) {
        // Keep most recently updated entries.
        entries.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
        while (entries.length > this.maxMemories) {
          const evicted = entries.pop();
          if (evicted) evictedKeys.push(evicted.key);
        }
      }

      const fileData: PersistedMemoryFile = { version: 1, entries };
      await writePrivateAtomic(this.dataDir, this.memoryPath, fileData);
      this.memoryCache = entries;
      this.memoryRevision += 1;
      return {
        entry: cloneMemoryEntry(nextEntry),
        totalCount: entries.length,
        evictedKeys,
      };
    });
  }

  async recall(options: MemoryRecallInput): Promise<MemoryRecallResult> {
    const entries = await this.loadMemories();
    const limit = Math.max(1, Math.min(50, options.limit ?? 10));
    const scored: MemoryRecallMatch[] = [];
    for (const entry of entries) {
      const score = scoreMemoryEntry(entry, options);
      if (score > 0) {
        scored.push({ entry, score });
      }
    }
    scored.sort((a, b) => {
      if (b.score !== a.score) return b.score - a.score;
      return b.entry.updatedAt.localeCompare(a.entry.updatedAt);
    });
    return {
      matches: scored.slice(0, limit),
      totalCount: entries.length,
    };
  }

  async list(options: MemoryListInput = {}): Promise<MemoryListResult> {
    const all = await this.loadMemories();
    const filtered = options.category
      ? all.filter((item) => item.category === options.category)
      : all;
    filtered.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
    const limit = Math.max(1, Math.min(200, options.limit ?? 50));
    return {
      entries: filtered.slice(0, limit),
      totalCount: all.length,
    };
  }

  forget(rawKey: string): Promise<MemoryForgetResult> {
    return this.ordered(async () => {
      const key = normalizeMemoryKey(rawKey);
      const entries = await this.readMemoriesFromDisk();
      const before = entries.length;
      const next = entries.filter((item) => item.key !== key);
      const removed = next.length !== before;
      if (removed) {
        const fileData: PersistedMemoryFile = { version: 1, entries: next };
        await writePrivateAtomic(this.dataDir, this.memoryPath, fileData);
        this.memoryCache = next;
        this.memoryRevision += 1;
      }
      return {
        removed,
        key,
        totalCount: next.length,
      };
    });
  }

  async buildSummary(limit = 12, options: MemorySummaryOptions = {}): Promise<string[]> {
    const maxTotalChars = options.maxTotalChars ?? MEMORY_SUMMARY_TOTAL_MAX_CHARS;
    if (limit <= 0 || maxTotalChars <= 0) return [];
    const all = await this.loadMemories();
    return formatMemorySummary(all, limit, options);
  }
}

export interface PluginMemoryRpcMethods {
  remember?: string;
  recall?: string;
  list?: string;
  forget?: string;
  count?: string;
  summary?: string;
}

export interface PluginMemoryBackendOptions {
  label?: string;
  timeoutMs?: number;
  methods?: PluginMemoryRpcMethods;
}

const pluginRememberOutputSchema = z.object({
  entry: memoryEntrySchema,
  totalCount: z.number().int().min(0),
  evictedKeys: z.array(z.string()).default([]),
  revision: z.number().int().min(0).optional(),
});

const pluginRecallOutputSchema = z.object({
  matches: z.array(
    z.object({
      entry: memoryEntrySchema,
      score: z.number(),
    }),
  ),
  totalCount: z.number().int().min(0),
});

const pluginListOutputSchema = z.object({
  entries: z.array(memoryEntrySchema),
  totalCount: z.number().int().min(0),
});

const pluginForgetOutputSchema = z.object({
  removed: z.boolean(),
  key: z.string(),
  totalCount: z.number().int().min(0),
  revision: z.number().int().min(0).optional(),
});

const pluginCountOutputSchema = z.object({
  totalCount: z.number().int().min(0),
  revision: z.number().int().min(0).optional(),
});

const pluginSummaryOutputSchema = z.object({
  lines: z.array(z.string()),
});

/**
 * Delegates Manager memory operations to another Paseo plugin over plugin RPC.
 *
 * Target plugins implement `memory.remember`, `memory.recall`, `memory.list`,
 * and `memory.forget`, plus optional `memory.count` and `memory.summary`.
 */
export class PluginMemoryBackend implements MemoryBackend {
  readonly id: string;
  readonly label: string;
  private readonly timeoutMs: number;
  private readonly methods: Required<PluginMemoryRpcMethods>;
  private revision = 0;

  constructor(
    private readonly pluginId: string,
    private readonly rpcCaller: PluginRpcCaller,
    options: PluginMemoryBackendOptions = {},
  ) {
    if (!PLUGIN_ID_RE.test(pluginId)) {
      throw new Error(`Invalid memory plugin ID "${pluginId}".`);
    }
    this.id = `plugin:${pluginId}`;
    this.label = options.label ?? `Plugin (${pluginId})`;
    this.timeoutMs = Math.max(
      200,
      Math.min(30_000, Math.floor(options.timeoutMs ?? PLUGIN_MEMORY_DEFAULT_TIMEOUT_MS)),
    );
    this.methods = {
      remember: options.methods?.remember ?? "memory.remember",
      recall: options.methods?.recall ?? "memory.recall",
      list: options.methods?.list ?? "memory.list",
      forget: options.methods?.forget ?? "memory.forget",
      count: options.methods?.count ?? "memory.count",
      summary: options.methods?.summary ?? "memory.summary",
    };
  }

  getRevision(): number {
    return this.revision;
  }

  private async invoke(method: string, input: Record<string, unknown>): Promise<unknown> {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const timeout = new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          const err = new Error(
            `Memory plugin "${this.pluginId}" RPC "${method}" timed out after ${this.timeoutMs}ms.`,
          );
          reject(err);
          controller.abort(err);
        }, this.timeoutMs);
      });
      return await Promise.race([
        this.rpcCaller(this.pluginId, method, input, controller.signal),
        timeout,
      ]);
    } finally {
      if (timer !== undefined) clearTimeout(timer);
    }
  }

  async count(): Promise<number> {
    try {
      const raw = await this.invoke(this.methods.count, {});
      const parsed = pluginCountOutputSchema.safeParse(raw);
      if (parsed.success) {
        if (parsed.data.revision !== undefined) {
          this.revision = Math.max(this.revision, parsed.data.revision);
        }
        return parsed.data.totalCount;
      }
    } catch {
      // Optional RPC; fall back to list().
    }
    const { totalCount } = await this.list({ limit: 1 });
    return totalCount;
  }

  async remember(input: MemoryRememberInput): Promise<MemoryRememberResult> {
    const raw = await this.invoke(this.methods.remember, {
      key: input.key,
      value: input.value,
      ...(input.category !== undefined ? { category: input.category } : {}),
      ...(input.tags !== undefined ? { tags: [...input.tags] } : {}),
      ...(input.source !== undefined ? { source: input.source } : {}),
    });
    const parsed = pluginRememberOutputSchema.parse(raw);
    this.revision =
      parsed.revision !== undefined
        ? Math.max(this.revision + 1, parsed.revision)
        : this.revision + 1;
    return {
      entry: cloneMemoryEntry(parsed.entry),
      totalCount: parsed.totalCount,
      evictedKeys: [...parsed.evictedKeys],
    };
  }

  async recall(input: MemoryRecallInput): Promise<MemoryRecallResult> {
    const raw = await this.invoke(this.methods.recall, {
      ...(input.query !== undefined ? { query: input.query } : {}),
      ...(input.category !== undefined ? { category: input.category } : {}),
      ...(input.tags !== undefined ? { tags: [...input.tags] } : {}),
      ...(input.limit !== undefined ? { limit: input.limit } : {}),
    });
    const parsed = pluginRecallOutputSchema.parse(raw);
    return {
      matches: parsed.matches.map((m) => ({
        entry: cloneMemoryEntry(m.entry),
        score: m.score,
      })),
      totalCount: parsed.totalCount,
    };
  }

  async list(input: MemoryListInput = {}): Promise<MemoryListResult> {
    const raw = await this.invoke(this.methods.list, {
      ...(input.category !== undefined ? { category: input.category } : {}),
      ...(input.limit !== undefined ? { limit: input.limit } : {}),
    });
    const parsed = pluginListOutputSchema.parse(raw);
    return {
      entries: parsed.entries.map(cloneMemoryEntry),
      totalCount: parsed.totalCount,
    };
  }

  async forget(key: string): Promise<MemoryForgetResult> {
    const raw = await this.invoke(this.methods.forget, { key });
    const parsed = pluginForgetOutputSchema.parse(raw);
    if (parsed.removed) {
      this.revision =
        parsed.revision !== undefined
          ? Math.max(this.revision + 1, parsed.revision)
          : this.revision + 1;
    }
    return {
      removed: parsed.removed,
      key: parsed.key,
      totalCount: parsed.totalCount,
    };
  }

  async buildSummary(limit = 12, options: MemorySummaryOptions = {}): Promise<string[]> {
    const maxTotalChars = options.maxTotalChars ?? MEMORY_SUMMARY_TOTAL_MAX_CHARS;
    if (limit <= 0 || maxTotalChars <= 0) return [];
    try {
      const raw = await this.invoke(this.methods.summary, { limit, maxTotalChars });
      const parsed = pluginSummaryOutputSchema.safeParse(raw);
      if (parsed.success) {
        return parsed.data.lines;
      }
    } catch {
      // Optional RPC; fall back to local summary formatting over list().
    }
    const { entries } = await this.list({ limit: MAX_MEMORY_ENTRIES });
    return formatMemorySummary(entries, limit, options);
  }
}

function resolvePluginRpcCaller(
  paseo?: PaseoApi,
  explicit?: PluginRpcCaller | null,
): PluginRpcCaller | null {
  if (explicit) return explicit;
  const candidate = (paseo as { invokePluginRpc?: unknown } | undefined)?.invokePluginRpc;
  if (typeof candidate === "function") {
    return (pluginId, method, input) =>
      (candidate as (pluginId: string, method: string, input: unknown) => Promise<unknown>).call(
        paseo,
        pluginId,
        method,
        input,
      );
  }
  return null;
}

/**
 * Registry of named `MemoryBackend` factories.
 *
 * Includes `"json"` by default and resolves `"plugin:<pluginId>"` specs to
 * `PluginMemoryBackend` when a plugin RPC caller is available.
 */
export class MemoryBackendRegistry {
  private readonly factories = new Map<string, MemoryBackendFactory>();

  constructor(registerDefaults = true) {
    if (registerDefaults) {
      this.register(
        DEFAULT_MEMORY_BACKEND_ID,
        (ctx) => new JsonMemoryBackend(ctx.dataDir, { maxMemories: ctx.maxMemories }),
      );
    }
  }

  register(id: string, factory: MemoryBackendFactory): void {
    const clean = id.trim().toLowerCase();
    if (!clean) {
      throw new Error("Memory backend ID cannot be empty.");
    }
    this.factories.set(clean, factory);
  }

  unregister(id: string): boolean {
    return this.factories.delete(id.trim().toLowerCase());
  }

  has(id: string): boolean {
    return this.factories.has(id.trim().toLowerCase());
  }

  list(): string[] {
    return [...this.factories.keys()].sort();
  }

  create(spec: string | undefined, ctx: MemoryBackendFactoryContext): MemoryBackend {
    const raw = (spec ?? "").trim();
    const key = raw ? raw.toLowerCase() : DEFAULT_MEMORY_BACKEND_ID;
    const factory = this.factories.get(key);
    if (factory) {
      return factory(ctx);
    }

    if (raw.toLowerCase().startsWith("plugin:")) {
      const pluginId = raw.slice("plugin:".length).trim();
      const caller = resolvePluginRpcCaller(ctx.paseo, ctx.rpcCaller);
      if (!caller) {
        throw new Error(
          `Memory backend "${raw}" requires plugin RPC support (invokePluginRpc is unavailable).`,
        );
      }
      return new PluginMemoryBackend(pluginId, caller, { timeoutMs: ctx.timeoutMs });
    }

    const available = this.list().join(", ");
    throw new Error(
      `Unknown Manager memory backend "${raw}". Available backends: ${available} (or "plugin:<pluginId>").`,
    );
  }
}

export const defaultMemoryBackendRegistry = new MemoryBackendRegistry();

export interface ResolveMemoryBackendOptions extends MemoryBackendFactoryContext {
  memory?: MemoryBackend;
  backend?: string;
  registry?: MemoryBackendRegistry;
}

export function resolveMemoryBackend(options: ResolveMemoryBackendOptions): MemoryBackend {
  if (options.memory) return options.memory;
  const registry = options.registry ?? defaultMemoryBackendRegistry;
  const spec = options.backend ?? process.env[MEMORY_BACKEND_ENV];
  return registry.create(spec, options);
}
