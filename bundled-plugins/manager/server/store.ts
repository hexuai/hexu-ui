import { readFile } from "node:fs/promises";
import path from "node:path";
import { z } from "zod";
import {
  DEFAULT_MANAGER_NAME,
  MAX_MANAGER_NAME_LENGTH,
  type MemoryEntry,
} from "../shared/contracts";
import {
  buildMemorySummaryFromBackend,
  JsonMemoryBackend,
  MAX_MEMORY_ENTRIES,
  parseStore,
  quarantine,
  writePrivateAtomic,
  type MemoryBackend,
  type MemoryForgetResult,
  type MemoryListInput,
  type MemoryListResult,
  type MemoryRecallInput,
  type MemoryRecallResult,
  type MemoryRememberInput,
  type MemoryRememberResult,
  type MemorySummaryOptions,
} from "./memory";

export {
  buildMemorySummaryFromBackend,
  DEFAULT_MEMORY_BACKEND_ID,
  defaultMemoryBackendRegistry,
  formatMemorySummary,
  JsonMemoryBackend,
  MAX_MEMORY_ENTRIES,
  MEMORY_BACKEND_ENV,
  MEMORY_SUMMARY_CUT_MARKER,
  MEMORY_SUMMARY_NOTE_MAX_CHARS,
  MEMORY_SUMMARY_OPEN_REQUESTS_MAX_CHARS,
  MEMORY_SUMMARY_TOTAL_MAX_CHARS,
  MemoryBackendRegistry,
  normalizeMemoryKey,
  normalizeMemoryTags,
  OPEN_REQUESTS_KEY,
  PLUGIN_MEMORY_DEFAULT_TIMEOUT_MS,
  PluginMemoryBackend,
  resolveMemoryBackend,
  scoreMemoryEntry,
  type MemoryBackend,
  type MemoryBackendFactory,
  type MemoryBackendFactoryContext,
  type MemoryForgetResult,
  type MemoryListInput,
  type MemoryListResult,
  type MemoryRecallInput,
  type MemoryRecallMatch,
  type MemoryRecallResult,
  type MemoryRememberInput,
  type MemoryRememberResult,
  type MemorySummaryOptions,
  type PluginMemoryBackendOptions,
  type PluginMemoryRpcMethods,
  type ResolveMemoryBackendOptions,
} from "./memory";

export function normalizeManagerName(raw?: string | null): string {
  const collapsed = (raw ?? "").replace(/\s+/g, " ").trim();
  if (!collapsed) return DEFAULT_MANAGER_NAME;
  return collapsed.slice(0, MAX_MANAGER_NAME_LENGTH).trim() || DEFAULT_MANAGER_NAME;
}

export interface PersistedManagerState {
  version: 1;
  name: string;
  agentId: string | null;
  workspaceId: string | null;
  pinned: boolean;
  provider: string | null;
  model: string | null;
  updatedAt: string | null;
}

const persistedStateSchema = z.object({
  version: z.literal(1),
  name: z.string().optional(),
  agentId: z.string().nullable().default(null),
  workspaceId: z.string().nullable().default(null),
  pinned: z.boolean().default(true),
  provider: z.string().nullable().default(null),
  model: z.string().nullable().default(null),
  updatedAt: z.string().nullable().default(null),
});

export function defaultManagerState(): PersistedManagerState {
  return {
    version: 1,
    name: DEFAULT_MANAGER_NAME,
    agentId: null,
    workspaceId: null,
    pinned: true,
    provider: null,
    model: null,
    updatedAt: null,
  };
}

function cloneState(state: PersistedManagerState): PersistedManagerState {
  return { ...state };
}

export interface ManagerStoreOptions {
  maxMemories?: number;
  memory?: MemoryBackend;
}

export class ManagerStore {
  readonly memory: MemoryBackend;
  private readonly statePath: string;
  private stateCache: PersistedManagerState | null = null;
  private queue: Promise<unknown> = Promise.resolve();

  getMemoryRevision(): number {
    return this.memory.getRevision();
  }

  get agentDirectory(): string {
    return path.join(this.dataDir, "manager");
  }

  constructor(
    private readonly dataDir: string,
    options: ManagerStoreOptions = {},
  ) {
    this.statePath = path.join(dataDir, "state.json");
    this.memory =
      options.memory ??
      new JsonMemoryBackend(dataDir, { maxMemories: options.maxMemories });
  }

  private ordered<T>(run: () => Promise<T>): Promise<T> {
    const next = this.queue.then(run, run);
    this.queue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  private async readStateFromDisk(): Promise<PersistedManagerState> {
    let raw: string;
    try {
      raw = await readFile(this.statePath, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return defaultManagerState();
      }
      throw error;
    }
    const document = await parseStore(this.statePath, raw);
    if (document === undefined) return defaultManagerState();
    try {
      const parsed = persistedStateSchema.parse(document);
      return {
        version: 1,
        name: normalizeManagerName(parsed.name),
        agentId: parsed.agentId,
        workspaceId: parsed.workspaceId,
        pinned: parsed.pinned,
        provider: parsed.provider,
        model: parsed.model,
        updatedAt: parsed.updatedAt,
      };
    } catch {
      await quarantine(this.statePath);
      return defaultManagerState();
    }
  }

  async loadState(): Promise<PersistedManagerState> {
    if (this.stateCache) return cloneState(this.stateCache);
    return this.ordered(async () => {
      if (this.stateCache) return cloneState(this.stateCache);
      const loaded = await this.readStateFromDisk();
      this.stateCache = loaded;
      return cloneState(loaded);
    });
  }

  updateState(
    mutator: (draft: PersistedManagerState) => PersistedManagerState | void,
    now: () => string = () => new Date().toISOString(),
  ): Promise<PersistedManagerState> {
    return this.ordered(async () => {
      const current = await this.readStateFromDisk();
      const updated = mutator(current) ?? current;
      updated.updatedAt = now();
      await writePrivateAtomic(this.dataDir, this.statePath, updated);
      this.stateCache = updated;
      return cloneState(updated);
    });
  }

  async loadMemories(): Promise<MemoryEntry[]> {
    if (this.memory instanceof JsonMemoryBackend) {
      return this.memory.loadMemories();
    }
    const { entries } = await this.memory.list({ limit: MAX_MEMORY_ENTRIES });
    return entries;
  }

  memoryCount(): Promise<number> {
    return this.memory.count();
  }

  remember(
    input: MemoryRememberInput,
    now?: () => string,
  ): Promise<MemoryRememberResult> {
    return this.memory.remember(input, now);
  }

  recall(options: MemoryRecallInput): Promise<MemoryRecallResult> {
    return this.memory.recall(options);
  }

  listMemories(options: MemoryListInput = {}): Promise<MemoryListResult> {
    return this.memory.list(options);
  }

  forget(rawKey: string): Promise<MemoryForgetResult> {
    return this.memory.forget(rawKey);
  }

  buildMemorySummary(
    limit = 12,
    options: MemorySummaryOptions = {},
  ): Promise<string[]> {
    return buildMemorySummaryFromBackend(this.memory, limit, options);
  }

  async dispose(): Promise<void> {
    await this.memory.dispose?.();
  }
}
