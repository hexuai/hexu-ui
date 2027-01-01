import type { PaseoApi } from "./context";
import {
  MANAGER_PLUGIN_ID,
  type AgentActionFailure,
  type AgentActionSkip,
  type AgentManageKind,
  type AgentTargetSummary,
  type BulkAgentActionKind,
  type BulkAgentOpResult,
  type WorkspaceActionKind,
  type WorkspaceCandidate,
} from "../shared/contracts";
import type { UiBridge } from "./actions";
import type { ManagerStore } from "./store";

export const PARENT_AGENT_ID_LABEL = "paseo.parent-agent-id";
const MAX_LIST_PAGES = 10;

export interface RawWorkspaceRecord {
  id: string;
  name: string;
  title: string | null;
  projectDisplayName: string | null;
  branch: string | null;
  directory: string;
  displayLabel: string;
}

export interface RawAgentRecord {
  id: string;
  title: string | null;
  workspaceId: string | null;
  parentAgentId: string | null;
  status: string;
  provider: string;
  archivedAt: string | null;
  running: boolean;
  labels: Record<string, string>;
  metadata: Record<string, unknown>;
}

export type WorkspaceResolution =
  | { status: "none" }
  | { status: "resolved"; workspace: WorkspaceCandidate }
  | { status: "ambiguous"; query: string; candidates: WorkspaceCandidate[] }
  | { status: "not_found"; query: string; candidates: WorkspaceCandidate[] };

export function extractParentAgentId(raw: Record<string, unknown>): string | null {
  const labels = raw.labels;
  if (labels && typeof labels === "object" && !Array.isArray(labels)) {
    const fromLabel = (labels as Record<string, unknown>)[PARENT_AGENT_ID_LABEL];
    if (typeof fromLabel === "string" && fromLabel.trim().length > 0) {
      return fromLabel.trim();
    }
  }
  const direct = raw.parentAgentId;
  if (typeof direct === "string" && direct.trim().length > 0) {
    return direct.trim();
  }
  return null;
}

export function isAgentRecordRunning(raw: Record<string, unknown>): boolean {
  const status = typeof raw.status === "string" ? raw.status.toLowerCase() : "";
  if (status === "running") return true;
  if (Array.isArray(raw.pendingPermissions) && raw.pendingPermissions.length > 0) return true;
  if (typeof raw.waitingOn === "number" && raw.waitingOn > 0) return true;
  const bg = raw.backgroundWork as { count?: unknown } | undefined;
  if (bg && typeof bg.count === "number" && bg.count > 0) return true;
  return false;
}

export function isProtectedManagerRecord(
  agent: Pick<RawAgentRecord, "id" | "labels" | "metadata">,
  managerAgentId: string | null,
  callerAgentId?: string | null,
): boolean {
  if (managerAgentId && agent.id === managerAgentId) return true;
  if (callerAgentId && agent.id === callerAgentId) return true;
  if (agent.labels.role === MANAGER_PLUGIN_ID || agent.labels.role === "paseo-manager") return true;
  const meta = agent.metadata[MANAGER_PLUGIN_ID] ?? agent.metadata["paseo-manager"];
  if (meta && typeof meta === "object" && !Array.isArray(meta)) {
    return (meta as Record<string, unknown>).role === "manager";
  }
  return false;
}

function toWorkspaceRecord(raw: Record<string, unknown>): RawWorkspaceRecord | null {
  const id = typeof raw.id === "string" ? raw.id.trim() : "";
  if (!id) return null;
  const name =
    typeof raw.name === "string" && raw.name.trim()
      ? raw.name.trim()
      : typeof raw.title === "string" && raw.title.trim()
        ? raw.title.trim()
        : id;
  const title = typeof raw.title === "string" && raw.title.trim() ? raw.title.trim() : null;
  const projectDisplayName =
    typeof raw.projectDisplayName === "string" && raw.projectDisplayName.trim()
      ? raw.projectDisplayName.trim()
      : null;
  const branch = typeof raw.branch === "string" && raw.branch.trim() ? raw.branch.trim() : null;
  const directory =
    typeof raw.workspaceDirectory === "string"
      ? raw.workspaceDirectory
      : typeof raw.directory === "string"
        ? raw.directory
        : typeof raw.cwd === "string"
          ? raw.cwd
          : "";
  const displayLabel =
    projectDisplayName && projectDisplayName.toLowerCase() !== name.toLowerCase()
      ? `${projectDisplayName} / ${name}`
      : name;
  return {
    id,
    name,
    title,
    projectDisplayName,
    branch,
    directory,
    displayLabel,
  };
}

function toWorkspaceCandidate(ws: RawWorkspaceRecord): WorkspaceCandidate {
  return {
    id: ws.id,
    name: ws.name,
    projectDisplayName: ws.projectDisplayName,
    branch: ws.branch,
    directory: ws.directory,
    displayLabel: ws.displayLabel,
  };
}

function toAgentRecord(raw: Record<string, unknown>): RawAgentRecord | null {
  const id = typeof raw.id === "string" ? raw.id.trim() : "";
  if (!id) return null;
  const labels: Record<string, string> = {};
  if (raw.labels && typeof raw.labels === "object" && !Array.isArray(raw.labels)) {
    for (const [k, v] of Object.entries(raw.labels as Record<string, unknown>)) {
      if (typeof v === "string") labels[k] = v;
    }
  }
  const metadata =
    raw.metadata && typeof raw.metadata === "object" && !Array.isArray(raw.metadata)
      ? (raw.metadata as Record<string, unknown>)
      : {};
  return {
    id,
    title: typeof raw.title === "string" && raw.title.trim() ? raw.title.trim() : null,
    workspaceId: typeof raw.workspaceId === "string" && raw.workspaceId.trim() ? raw.workspaceId.trim() : null,
    parentAgentId: extractParentAgentId(raw),
    status: typeof raw.status === "string" ? raw.status : "unknown",
    provider: typeof raw.provider === "string" ? raw.provider : "",
    archivedAt: typeof raw.archivedAt === "string" && raw.archivedAt.trim() ? raw.archivedAt.trim() : null,
    running: isAgentRecordRunning(raw),
    labels,
    metadata,
  };
}

function toAgentTargetSummary(
  agent: RawAgentRecord,
  workspaceNames: ReadonlyMap<string, string>,
): AgentTargetSummary {
  return {
    agentId: agent.id,
    title: agent.title,
    workspaceId: agent.workspaceId,
    workspaceName: agent.workspaceId ? (workspaceNames.get(agent.workspaceId) ?? null) : null,
    parentAgentId: agent.parentAgentId,
    status: agent.status,
    provider: agent.provider,
  };
}

export async function listAllWorkspaces(paseo: PaseoApi): Promise<RawWorkspaceRecord[]> {
  const seen = new Set<string>();
  const out: RawWorkspaceRecord[] = [];
  let cursor: string | undefined;

  for (let page = 0; page < MAX_LIST_PAGES; page += 1) {
    const res = (await paseo.workspaces.list({
      page: cursor ? { limit: 200, cursor } : { limit: 200 },
    } as never)) as {
      entries?: unknown[];
      pageInfo?: { hasMore?: boolean; endCursor?: string | null; nextCursor?: string | null };
    };
    for (const entry of res?.entries ?? []) {
      const rec = toWorkspaceRecord((entry ?? {}) as Record<string, unknown>);
      if (rec && !seen.has(rec.id)) {
        seen.add(rec.id);
        out.push(rec);
      }
    }
    const nextCursor = res?.pageInfo?.endCursor ?? res?.pageInfo?.nextCursor ?? null;
    if (!res?.pageInfo?.hasMore || !nextCursor || nextCursor === cursor) break;
    cursor = nextCursor;
  }

  return out;
}

export function agentSnapshot(entry: Record<string, unknown>): Record<string, unknown> {
  return entry.agent && typeof entry.agent === "object"
    ? entry.agent as Record<string, unknown>
    : entry;
}

export async function listRawAgents(paseo: PaseoApi): Promise<Array<Record<string, unknown>>> {
  const seen = new Set<string>();
  const out: Array<Record<string, unknown>> = [];
  let cursor: string | undefined;

  for (let page = 0; page < MAX_LIST_PAGES; page += 1) {
    const res = (await paseo.agents.list({
      page: cursor ? { limit: 200, cursor } : { limit: 200 },
    } as never)) as {
      entries?: unknown[];
      pageInfo?: { hasMore?: boolean; endCursor?: string | null; nextCursor?: string | null };
    };
    for (const entry of res?.entries ?? []) {
      const rec = agentSnapshot((entry ?? {}) as Record<string, unknown>);
      const id = typeof rec.id === "string" ? rec.id.trim() : "";
      if (id && !seen.has(id)) {
        seen.add(id);
        out.push(rec);
      }
    }
    const nextCursor = res?.pageInfo?.endCursor ?? res?.pageInfo?.nextCursor ?? null;
    if (!res?.pageInfo?.hasMore || !nextCursor || nextCursor === cursor) break;
    cursor = nextCursor;
  }

  return out;
}

export async function listAllAgents(paseo: PaseoApi): Promise<RawAgentRecord[]> {
  const rawList = await listRawAgents(paseo);
  const out: RawAgentRecord[] = [];
  for (const entry of rawList) {
    const rec = toAgentRecord(entry);
    if (rec) out.push(rec);
  }
  return out;
}

function tokenizeQuery(query: string): string[] {
  return query
    .toLowerCase()
    .split(/[^a-z0-9_.-]+/)
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
}

export function resolveWorkspaceFromList(
  workspaces: readonly RawWorkspaceRecord[],
  input: { workspaceId?: string; workspace?: string },
): WorkspaceResolution {
  const exactId = input.workspaceId?.trim() || "";
  if (exactId) {
    const found = workspaces.find((ws) => ws.id === exactId);
    if (found) return { status: "resolved", workspace: toWorkspaceCandidate(found) };
    return {
      status: "not_found",
      query: exactId,
      candidates: workspaces.slice(0, 10).map(toWorkspaceCandidate),
    };
  }

  const rawQuery = input.workspace?.trim() || "";
  if (!rawQuery) return { status: "none" };

  const queryLower = rawQuery.toLowerCase();
  const normalizedSlash = queryLower.replace(/\s*\/\s*/g, " / ");

  // 1. Exact ID match via workspace query.
  const byId = workspaces.find((ws) => ws.id === rawQuery);
  if (byId) return { status: "resolved", workspace: toWorkspaceCandidate(byId) };

  // 2. Exact case-insensitive match on name, title, branch, or "project / name".
  const exactMatches = workspaces.filter((ws) => {
    const fields = [
      ws.name,
      ws.title ?? "",
      ws.branch ?? "",
      ws.displayLabel,
      ws.projectDisplayName ? `${ws.projectDisplayName}/${ws.name}` : "",
    ]
      .filter(Boolean)
      .map((f) => f.toLowerCase());
    return fields.some((f) => f === queryLower || f === normalizedSlash);
  });
  if (exactMatches.length === 1) {
    return { status: "resolved", workspace: toWorkspaceCandidate(exactMatches[0]) };
  }
  if (exactMatches.length > 1) {
    return {
      status: "ambiguous",
      query: rawQuery,
      candidates: exactMatches.map(toWorkspaceCandidate),
    };
  }

  // 3. Fuzzy substring match across displayLabel, name, title, project, branch, directory.
  const substringMatches = workspaces.filter((ws) => {
    const haystack = [
      ws.displayLabel,
      ws.name,
      ws.title ?? "",
      ws.projectDisplayName ?? "",
      ws.branch ?? "",
      ws.directory,
      ws.id,
    ]
      .join(" ")
      .toLowerCase();
    return haystack.includes(queryLower) || haystack.includes(normalizedSlash);
  });
  if (substringMatches.length === 1) {
    return { status: "resolved", workspace: toWorkspaceCandidate(substringMatches[0]) };
  }
  if (substringMatches.length > 1) {
    return {
      status: "ambiguous",
      query: rawQuery,
      candidates: substringMatches.map(toWorkspaceCandidate),
    };
  }

  // 4. Multi-token match (all tokens appear across project / name / branch / directory).
  const tokens = tokenizeQuery(rawQuery);
  if (tokens.length > 1) {
    const tokenMatches = workspaces.filter((ws) => {
      const haystack = [
        ws.displayLabel,
        ws.name,
        ws.title ?? "",
        ws.projectDisplayName ?? "",
        ws.branch ?? "",
        ws.directory,
      ]
        .join(" ")
        .toLowerCase();
      return tokens.every((tok) => haystack.includes(tok));
    });
    if (tokenMatches.length === 1) {
      return { status: "resolved", workspace: toWorkspaceCandidate(tokenMatches[0]) };
    }
    if (tokenMatches.length > 1) {
      return {
        status: "ambiguous",
        query: rawQuery,
        candidates: tokenMatches.map(toWorkspaceCandidate),
      };
    }
  }

  return {
    status: "not_found",
    query: rawQuery,
    candidates: workspaces.slice(0, 10).map(toWorkspaceCandidate),
  };
}

export function resolveAgentQuery(
  pool: readonly RawAgentRecord[],
  rawQuery: string,
): { status: "resolved"; agent: RawAgentRecord } | { status: "ambiguous"; agents: RawAgentRecord[] } | { status: "not_found" } {
  const q = rawQuery.trim();
  const qLower = q.toLowerCase();
  const byId = pool.find((a) => a.id === q);
  if (byId) return { status: "resolved", agent: byId };

  const exactTitle = pool.filter((a) => (a.title ?? "").toLowerCase() === qLower);
  if (exactTitle.length === 1) return { status: "resolved", agent: exactTitle[0] };
  if (exactTitle.length > 1) return { status: "ambiguous", agents: exactTitle };

  const subMatches = pool.filter((a) => {
    const title = (a.title ?? "").toLowerCase();
    return title.includes(qLower) || a.id.toLowerCase().startsWith(qLower);
  });
  if (subMatches.length === 1) return { status: "resolved", agent: subMatches[0] };
  if (subMatches.length > 1) return { status: "ambiguous", agents: subMatches };

  const tokens = tokenizeQuery(q);
  if (tokens.length > 1) {
    const tokenMatches = pool.filter((a) => {
      const hay = `${a.title ?? ""} ${a.id} ${a.provider}`.toLowerCase();
      return tokens.every((tok) => hay.includes(tok));
    });
    if (tokenMatches.length === 1) return { status: "resolved", agent: tokenMatches[0] };
    if (tokenMatches.length > 1) return { status: "ambiguous", agents: tokenMatches };
  }

  return { status: "not_found" };
}

function formatError(err: unknown): string {
  return err instanceof Error ? err.message : String(err ?? "unknown error");
}

function collectExplicitIds(agentId?: string, agentIds?: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  if (agentId && agentId.trim()) {
    seen.add(agentId.trim());
    out.push(agentId.trim());
  }
  for (const id of agentIds ?? []) {
    const trimmed = id.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      out.push(trimmed);
    }
  }
  return out;
}

export async function bulkAgentAction(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  input: {
    action: BulkAgentActionKind;
    workspace?: string;
    workspaceId?: string;
    parentAgentId?: string;
    agentId?: string;
    agentIds?: readonly string[];
    query?: string;
    onlySubagents?: boolean;
    confirm?: boolean;
    includeRunning?: boolean;
    dryRun?: boolean;
  },
  options: { callerAgentId?: string | null } = {},
): Promise<BulkAgentOpResult> {
  const action = input.action;
  const dryRun = input.dryRun === true;
  const includeRunning = input.includeRunning === true;
  const onlySubagents = action === "detach" ? true : input.onlySubagents === true;
  const explicitIds = collectExplicitIds(input.agentId, input.agentIds);
  const parentFilter = input.parentAgentId?.trim() || "";
  const queryFilter = input.query?.trim() || "";
  const hasWorkspaceFilter = Boolean(input.workspaceId?.trim() || input.workspace?.trim());

  if (explicitIds.length === 0 && !parentFilter && !queryFilter && !hasWorkspaceFilter) {
    return {
      ok: false,
      action,
      dryRun,
      workspace: null,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      dispatchedToUi: false,
      message: `Specify at least one selector (workspace, workspaceId, parentAgentId, agentId, agentIds, or query) before running ${action}.`,
    };
  }

  const [workspaces, agents, managerState] = await Promise.all([
    listAllWorkspaces(paseo),
    listAllAgents(paseo),
    store.loadState(),
  ]);

  const workspaceNames = new Map<string, string>();
  for (const ws of workspaces) {
    workspaceNames.set(ws.id, ws.displayLabel);
  }

  const wsRes = resolveWorkspaceFromList(workspaces, {
    workspaceId: input.workspaceId,
    workspace: input.workspace,
  });
  if (wsRes.status === "ambiguous") {
    const names = wsRes.candidates.map((c) => `${c.displayLabel} (${c.id})`).join(", ");
    return {
      ok: false,
      action,
      dryRun,
      workspace: null,
      ambiguousWorkspaces: wsRes.candidates,
      ambiguousAgents: [],
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      dispatchedToUi: false,
      message: `Workspace "${wsRes.query}" matched multiple workspaces: ${names}. Specify the exact workspaceId or a more specific name.`,
    };
  }
  if (wsRes.status === "not_found") {
    return {
      ok: false,
      action,
      dryRun,
      workspace: null,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      dispatchedToUi: false,
      message: `No workspace matched "${wsRes.query}".`,
    };
  }

  const resolvedWorkspace = wsRes.status === "resolved" ? wsRes.workspace : null;
  const managerAgentId = managerState.agentId;
  const callerAgentId = options.callerAgentId ?? null;

  const agentById = new Map<string, RawAgentRecord>();
  for (const agent of agents) {
    agentById.set(agent.id, agent);
  }

  const targets: RawAgentRecord[] = [];
  const skipped: AgentActionSkip[] = [];

  const evaluateCandidate = (agent: RawAgentRecord, fromExplicit: boolean): void => {
    if (agent.archivedAt) {
      if (fromExplicit) {
        skipped.push({ agentId: agent.id, title: agent.title, reason: "already_archived" });
      }
      return;
    }
    if (isProtectedManagerRecord(agent, managerAgentId, callerAgentId)) {
      skipped.push({ agentId: agent.id, title: agent.title, reason: "protected_manager" });
      return;
    }
    if (resolvedWorkspace && agent.workspaceId !== resolvedWorkspace.id) {
      if (fromExplicit) {
        skipped.push({ agentId: agent.id, title: agent.title, reason: "outside_workspace" });
      }
      return;
    }
    if (parentFilter && agent.parentAgentId !== parentFilter) {
      if (fromExplicit) {
        skipped.push({ agentId: agent.id, title: agent.title, reason: "different_parent" });
      }
      return;
    }
    if (onlySubagents && !agent.parentAgentId) {
      if (fromExplicit) {
        skipped.push({ agentId: agent.id, title: agent.title, reason: "not_a_subagent" });
      }
      return;
    }
    if (action === "archive" && agent.running && !includeRunning) {
      skipped.push({
        agentId: agent.id,
        title: agent.title,
        reason: "running_requires_include_running",
      });
      return;
    }
    if (action === "cancel" && !agent.running) {
      if (fromExplicit) {
        skipped.push({ agentId: agent.id, title: agent.title, reason: "not_running" });
      }
      return;
    }
    targets.push(agent);
  };

  if (explicitIds.length > 0) {
    for (const id of explicitIds) {
      let record = agentById.get(id) ?? null;
      if (!record) {
        try {
          const refreshed = await paseo.agents.ref(id).refresh();
          const snap =
            refreshed && typeof refreshed === "object" && "agent" in refreshed
              ? ((refreshed as { agent?: unknown }).agent as Record<string, unknown> | undefined)
              : (refreshed as unknown as Record<string, unknown> | null);
          if (snap) record = toAgentRecord(snap);
        } catch {
          // Leave missing.
        }
      }
      if (!record) {
        skipped.push({ agentId: id, title: null, reason: "not_found" });
        continue;
      }
      evaluateCandidate(record, true);
    }
  } else {
    let pool = agents.filter((a) => !a.archivedAt);
    if (resolvedWorkspace) {
      pool = pool.filter((a) => a.workspaceId === resolvedWorkspace.id);
    }
    if (parentFilter) {
      pool = pool.filter((a) => a.parentAgentId === parentFilter);
    }
    if (onlySubagents) {
      pool = pool.filter((a) => a.parentAgentId !== null);
    }

    if (queryFilter) {
      const qRes = resolveAgentQuery(pool, queryFilter);
      if (qRes.status === "ambiguous") {
        const summaries = qRes.agents.map((a) => toAgentTargetSummary(a, workspaceNames));
        return {
          ok: false,
          action,
          dryRun,
          workspace: resolvedWorkspace,
          ambiguousWorkspaces: [],
          ambiguousAgents: summaries,
          targets: [],
          succeeded: [],
          failed: [],
          skipped,
          dispatchedToUi: false,
          message: `Query "${queryFilter}" matched multiple agents. Specify an exact agentId.`,
        };
      }
      if (qRes.status === "not_found") {
        return {
          ok: false,
          action,
          dryRun,
          workspace: resolvedWorkspace,
          ambiguousWorkspaces: [],
          ambiguousAgents: [],
          targets: [],
          succeeded: [],
          failed: [],
          skipped,
          dispatchedToUi: false,
          message: `No matching ${onlySubagents ? "subagent" : "agent"} found for "${queryFilter}".`,
        };
      }
      evaluateCandidate(qRes.agent, true);
    } else {
      for (const candidate of pool) {
        evaluateCandidate(candidate, false);
      }
    }
  }

  const targetSummaries = targets.map((a) => toAgentTargetSummary(a, workspaceNames));
  const scopeDesc = resolvedWorkspace
    ? `workspace "${resolvedWorkspace.displayLabel}"`
    : parentFilter
      ? `parent agent "${parentFilter}"`
      : "selected agents";

  if (dryRun || (targets.length > 0 && input.confirm !== true)) {
    return {
      ok: dryRun,
      action,
      dryRun,
      workspace: resolvedWorkspace,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      targets: targetSummaries,
      succeeded: [],
      failed: [],
      skipped,
      dispatchedToUi: false,
      message: !dryRun ? `Use confirm: true to ${action} these agents.` :
        targets.length > 0
          ? `Dry run: would ${action} ${targets.length} ${onlySubagents ? "subagent" : "agent"}${targets.length === 1 ? "" : "s"} in ${scopeDesc}.`
          : `Dry run: no eligible ${onlySubagents ? "subagents" : "agents"} to ${action} in ${scopeDesc}.`,
    };
  }

  if (targets.length === 0) {
    const blockedByProtected = skipped.some((s) => s.reason === "protected_manager");
    const blockedByRunning = skipped.some((s) => s.reason === "running_requires_include_running");
    const ok = explicitIds.length === 0 && !blockedByProtected && !blockedByRunning;
    let message = `No eligible ${onlySubagents ? "subagents" : "agents"} to ${action} in ${scopeDesc}.`;
    if (blockedByProtected && explicitIds.length > 0) {
      message = `Refused to ${action} the Manager agent itself.`;
    } else if (blockedByRunning) {
      message = `Skipped running agent(s) in ${scopeDesc}. Pass includeRunning: true to archive running agents.`;
    }
    return {
      ok,
      action,
      dryRun: false,
      workspace: resolvedWorkspace,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      targets: [],
      succeeded: [],
      failed: [],
      skipped,
      dispatchedToUi: false,
      message,
    };
  }

  const succeeded: AgentTargetSummary[] = [];
  const failed: AgentActionFailure[] = [];
  const fallbackIds: string[] = [];

  for (let i = 0; i < targets.length; i += 1) {
    const agent = targets[i];
    const summary = targetSummaries[i];
    const ref = paseo.agents.ref(agent.id) as unknown as {
      detach?: () => Promise<unknown>;
      archive?: () => Promise<unknown>;
      cancel?: () => Promise<unknown>;
    };
    const fn =
      action === "detach"
        ? ref.detach
        : action === "archive"
          ? ref.archive
          : ref.cancel;

    if (typeof fn !== "function") {
      fallbackIds.push(agent.id);
      continue;
    }

    try {
      await fn();
      succeeded.push(summary);
    } catch (err) {
      failed.push({ ...summary, error: formatError(err) });
    }
  }

  let dispatchedToUi = false;
  const uiActionKind =
    action === "detach"
      ? "detach_subagents"
      : action === "archive"
        ? "archive_agents"
        : "cancel_agents";

  if (fallbackIds.length > 0) {
    await bridge.enqueueAction(uiActionKind, {
      agentIds: fallbackIds,
      confirm: true,
      workspaceId: resolvedWorkspace?.id ?? null,
      includeRunning,
      alreadyExecuted: false,
    });
    dispatchedToUi = true;
  } else if (succeeded.length > 0) {
    const verb =
      action === "detach" ? "Detached" : action === "archive" ? "Archived" : "Cancelled";
    const noun = onlySubagents ? "subagent" : "agent";
    const toastSummary = `${verb} ${succeeded.length} ${noun}${succeeded.length === 1 ? "" : "s"}${resolvedWorkspace ? ` in ${resolvedWorkspace.name}` : ""}`;
    await bridge.enqueueAction(uiActionKind, {
      agentIds: succeeded.map((s) => s.agentId),
      workspaceId: resolvedWorkspace?.id ?? null,
      alreadyExecuted: true,
      summary: toastSummary,
    });
  }

  const ok = failed.length === 0 && (succeeded.length > 0 || dispatchedToUi);
  const parts: string[] = [];
  if (succeeded.length > 0) {
    const verb =
      action === "detach" ? "Detached" : action === "archive" ? "Archived" : "Cancelled";
    parts.push(
      `${verb} ${succeeded.length} ${onlySubagents ? "subagent" : "agent"}${succeeded.length === 1 ? "" : "s"} in ${scopeDesc}`,
    );
  }
  if (dispatchedToUi) {
    parts.push(`Dispatched ${action} for ${fallbackIds.length} target(s) to hexu`);
  }
  if (failed.length > 0) {
    parts.push(`${failed.length} failed`);
  }
  if (skipped.length > 0) {
    parts.push(`${skipped.length} skipped`);
  }

  return {
    ok,
    action,
    dryRun: false,
    workspace: resolvedWorkspace,
    ambiguousWorkspaces: [],
    ambiguousAgents: [],
    targets: targetSummaries,
    succeeded,
    failed,
    skipped,
    dispatchedToUi,
    message: `${parts.join("; ")}.`,
  };
}

export async function detachSubagentsAction(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  input: {
    agentId?: string;
    agentIds?: readonly string[];
    query?: string;
    workspace?: string;
    workspaceId?: string;
    confirm?: boolean;
    parentAgentId?: string;
    dryRun?: boolean;
  } = {},
  options: { callerAgentId?: string | null } = {},
): Promise<BulkAgentOpResult> {
  return bulkAgentAction(
    paseo,
    store,
    bridge,
    {
      ...input,
      action: "detach",
      onlySubagents: true,
    },
    options,
  );
}

export async function workspaceActionHandler(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  input: {
    action: WorkspaceActionKind;
    workspace?: string;
    workspaceId?: string;
    name?: string;
    projectId?: string;
    directory?: string;
    provider?: string;
    title?: string;
    prompt?: string;
    confirm?: boolean;
    force?: boolean;
    dryRun?: boolean;
  },
): Promise<{
  ok: boolean;
  action: WorkspaceActionKind;
  dryRun: boolean;
  requiresConfirmation: boolean;
  workspace: WorkspaceCandidate | null;
  ambiguousWorkspaces: WorkspaceCandidate[];
  createdAgentId: string | null;
  message: string;
}> {
  const dryRun = input.dryRun === true;

  if (input.action === "create") {
    const dir = input.directory?.trim() || "";
    const projectId = input.projectId?.trim() || "";
    const name = input.name?.trim() || "";
    if (!dir && !projectId) {
      if (!dryRun) await bridge.enqueueAction("open_new_workspace", {});
      return {
        ok: true,
        action: "create",
        dryRun,
        requiresConfirmation: false,
        workspace: null,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: dryRun ? "Would open New Workspace." : "Opened the New Workspace page in hexu.",
      };
    }
    if (dryRun) {
      return {
        ok: true,
        action: "create",
        dryRun: true,
        requiresConfirmation: false,
        workspace: null,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Dry run: would create/open workspace${dir ? ` at "${dir}"` : ""}${projectId ? ` in project "${projectId}"` : ""}.`,
      };
    }
    const workspacesApi = paseo.workspaces as unknown as {
      open?: (opts: { cwd: string }) => Promise<{ id: string; refresh?: () => Promise<unknown> }>;
      create?: (opts: Record<string, unknown>) => Promise<{ id: string; refresh?: () => Promise<unknown> }>;
    };
    try {
      if (dir && typeof workspacesApi.open === "function" && !projectId) {
        const handle = await workspacesApi.open({ cwd: dir });
        await bridge.enqueueAction("select_workspace", { workspaceId: handle.id, ping: true });
        return {
          ok: true,
          action: "create",
          dryRun: false,
          requiresConfirmation: false,
          workspace: {
            id: handle.id,
            name: name || handle.id,
            projectDisplayName: null,
            branch: null,
            directory: dir,
            displayLabel: name || handle.id,
          },
          ambiguousWorkspaces: [],
          createdAgentId: null,
          message: `Opened workspace "${handle.id}" for "${dir}".`,
        };
      }
      if (typeof workspacesApi.create === "function") {
        const createPayload: Record<string, unknown> = {};
        if (projectId) createPayload.projectId = projectId;
        if (dir) createPayload.cwd = dir;
        if (name) createPayload.name = name;
        const handle = await workspacesApi.create(createPayload);
        await bridge.enqueueAction("select_workspace", { workspaceId: handle.id, ping: true });
        return {
          ok: true,
          action: "create",
          dryRun: false,
          requiresConfirmation: false,
          workspace: {
            id: handle.id,
            name: name || handle.id,
            projectDisplayName: null,
            branch: null,
            directory: dir,
            displayLabel: name || handle.id,
          },
          ambiguousWorkspaces: [],
          createdAgentId: null,
          message: `Created workspace "${handle.id}".`,
        };
      }
    } catch (err) {
      return {
        ok: false,
        action: "create",
        dryRun: false,
        requiresConfirmation: false,
        workspace: null,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Could not create workspace: ${formatError(err)}`,
      };
    }
    await bridge.enqueueAction("open_new_workspace", {
      ...(projectId ? { projectId } : {}),
      ...(dir ? { directory: dir } : {}),
    });
    return {
      ok: true,
      action: "create",
      dryRun: false,
      requiresConfirmation: false,
      workspace: null,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: "Opened the New Workspace page in hexu.",
    };
  }

  const workspaces = await listAllWorkspaces(paseo);
  const wsRes = resolveWorkspaceFromList(workspaces, {
    workspaceId: input.workspaceId,
    workspace: input.workspace,
  });

  if (wsRes.status === "none") {
    return {
      ok: false,
      action: input.action,
      dryRun,
      requiresConfirmation: false,
      workspace: null,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: `Specify workspace or workspaceId for workspace action "${input.action}".`,
    };
  }
  if (wsRes.status === "ambiguous") {
    const names = wsRes.candidates.map((c) => `${c.displayLabel} (${c.id})`).join(", ");
    return {
      ok: false,
      action: input.action,
      dryRun,
      requiresConfirmation: false,
      workspace: null,
      ambiguousWorkspaces: wsRes.candidates,
      createdAgentId: null,
      message: `Workspace "${wsRes.query}" matched multiple workspaces: ${names}. Specify the exact workspaceId.`,
    };
  }
  if (wsRes.status === "not_found") {
    return {
      ok: false,
      action: input.action,
      dryRun,
      requiresConfirmation: false,
      workspace: null,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: `No workspace matched "${wsRes.query}".`,
    };
  }

  const ws = wsRes.workspace;

  if (input.action === "select") {
    if (!dryRun) await bridge.enqueueAction("select_workspace", { workspaceId: ws.id, ping: true });
    return {
      ok: true,
      action: "select",
      dryRun,
      requiresConfirmation: false,
      workspace: ws,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: dryRun ? "Would select this workspace." : `Selected workspace "${ws.displayLabel}".`,
    };
  }

  if (input.action === "pin" || input.action === "unpin") {
    const pinned = input.action === "pin";
    if (dryRun) {
      return {
        ok: true,
        action: input.action,
        dryRun: true,
        requiresConfirmation: false,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Dry run: would ${input.action} workspace "${ws.displayLabel}".`,
      };
    }
    const wsRef = paseo.workspaces.ref(ws.id) as unknown as {
      setPinned?: (p: boolean) => Promise<unknown>;
    };
    let executedOnDaemon = false;
    if (typeof wsRef.setPinned === "function") {
      try {
        await wsRef.setPinned(pinned);
        executedOnDaemon = true;
      } catch (err) {
        return {
          ok: false,
          action: input.action,
          dryRun: false,
          requiresConfirmation: false,
          workspace: ws,
          ambiguousWorkspaces: [],
          createdAgentId: null,
          message: `Could not ${input.action} workspace "${ws.displayLabel}": ${formatError(err)}`,
        };
      }
    }
    await bridge.enqueueAction("pin_workspace", {
      workspaceId: ws.id,
      pinned,
      alreadyExecuted: executedOnDaemon,
    });
    return {
      ok: true,
      action: input.action,
      dryRun: false,
      requiresConfirmation: false,
      workspace: ws,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: `${pinned ? "Pinned" : "Unpinned"} workspace "${ws.displayLabel}".`,
    };
  }

  if (input.action === "rename") {
    const nextName = input.name?.trim() || "";
    if (!nextName) {
      return {
        ok: false,
        action: "rename",
        dryRun,
        requiresConfirmation: false,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: "Provide a non-empty name to rename the workspace.",
      };
    }
    if (dryRun) {
      return {
        ok: true,
        action: "rename",
        dryRun: true,
        requiresConfirmation: false,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Dry run: would rename workspace "${ws.displayLabel}" to "${nextName}".`,
      };
    }
    await bridge.enqueueAction("rename_workspace", { workspaceId: ws.id, name: nextName });
    return {
      ok: true,
      action: "rename",
      dryRun: false,
      requiresConfirmation: false,
      workspace: ws,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: `Requested rename of workspace "${ws.displayLabel}" to "${nextName}".`,
    };
  }

  if (input.action === "archive") {
    const [managerState, agents] = await Promise.all([
      store.loadState(),
      listAllAgents(paseo),
    ]);
    const hostsManager =
      managerState.workspaceId === ws.id ||
      agents.some(
        (a) =>
          !a.archivedAt &&
          a.workspaceId === ws.id &&
          isProtectedManagerRecord(a, managerState.agentId),
      );
    if (hostsManager) {
      return {
        ok: false,
        action: "archive",
        dryRun,
        requiresConfirmation: false,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Refused to archive workspace "${ws.displayLabel}" because it hosts the Manager agent.`,
      };
    }
    if (dryRun) {
      return {
        ok: true,
        action: "archive",
        dryRun: true,
        requiresConfirmation: !input.confirm,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Dry run: would archive workspace "${ws.displayLabel}" (${ws.id}).`,
      };
    }
    if (input.confirm !== true) {
      return {
        ok: false,
        action: "archive",
        dryRun: false,
        requiresConfirmation: true,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Archiving workspace "${ws.displayLabel}" requires confirm: true.`,
      };
    }
    const wsApi = paseo.workspaces as unknown as {
      archive?: (id: string, opts?: { force?: boolean }) => Promise<unknown>;
      ref: (id: string) => { archive?: (opts?: { force?: boolean }) => Promise<unknown> };
    };
    try {
      if (typeof wsApi.archive === "function") {
        await wsApi.archive(ws.id, { force: input.force === true });
      } else {
        const ref = wsApi.ref(ws.id);
        if (typeof ref.archive === "function") {
          await ref.archive({ force: input.force === true });
        } else {
          await bridge.enqueueAction("archive_workspace", {
            workspaceId: ws.id,
            force: input.force === true,
            confirm: true,
          });
        }
      }
      await bridge.enqueueAction("show_toast", {
        message: `Archived workspace "${ws.name}"`,
      });
      return {
        ok: true,
        action: "archive",
        dryRun: false,
        requiresConfirmation: false,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Archived workspace "${ws.displayLabel}".`,
      };
    } catch (err) {
      return {
        ok: false,
        action: "archive",
        dryRun: false,
        requiresConfirmation: false,
        workspace: ws,
        ambiguousWorkspaces: [],
        createdAgentId: null,
        message: `Could not archive workspace "${ws.displayLabel}": ${formatError(err)}`,
      };
    }
  }

  // action === "create_agent"
  const providerSpec = input.provider?.trim() || "";
  if (!providerSpec && !input.prompt?.trim()) {
    if (!dryRun) await bridge.enqueueAction("open_new_workspace", { workspaceId: ws.id });
    return {
      ok: true,
      action: "create_agent",
      dryRun,
      requiresConfirmation: false,
      workspace: ws,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: dryRun ? "Would open the agent composer." : `Opened new agent composer in workspace "${ws.displayLabel}".`,
    };
  }
  if (dryRun || (input.prompt?.trim() && input.confirm !== true)) {
    return {
      ok: dryRun,
      action: "create_agent",
      dryRun,
      requiresConfirmation: !!input.prompt?.trim() && input.confirm !== true,
      workspace: ws,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: !dryRun ? "Use confirm: true to launch an agent with a prompt." : `Dry run: would create a new agent in workspace "${ws.displayLabel}".`,
    };
  }
  try {
    let resolvedProvider = providerSpec;
    if (!resolvedProvider) {
      const avail = await paseo.providers.listAvailable().catch(() => null);
      const first = (avail?.providers ?? []).find((p) => p && p.available);
      resolvedProvider = first ? String(first.provider) : "claude";
    }
    const handle = await paseo.workspaces.ref(ws.id).agents.create({
      config: { provider: resolvedProvider as never },
      ...(input.title?.trim() ? { title: input.title.trim() } : {}),
      ...(input.prompt?.trim() ? { prompt: input.prompt.trim() } : {}),
    });
    await bridge.enqueueAction("select_agent", {
      agentId: handle.id,
      ping: true,
      label: input.title?.trim() ? `Created "${input.title.trim()}"` : "Created agent",
    });
    return {
      ok: true,
      action: "create_agent",
      dryRun: false,
      requiresConfirmation: false,
      workspace: ws,
      ambiguousWorkspaces: [],
      createdAgentId: handle.id,
      message: `Created agent "${handle.id}" in workspace "${ws.displayLabel}".`,
    };
  } catch (err) {
    return {
      ok: false,
      action: "create_agent",
      dryRun: false,
      requiresConfirmation: false,
      workspace: ws,
      ambiguousWorkspaces: [],
      createdAgentId: null,
      message: `Could not create agent in workspace "${ws.displayLabel}": ${formatError(err)}`,
    };
  }
}

export async function manageAgentAction(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  input: {
    action: AgentManageKind;
    agentId?: string;
    query?: string;
    workspace?: string;
    workspaceId?: string;
    title?: string;
    openBeside?: boolean;
    confirm?: boolean;
    includeRunning?: boolean;
    dryRun?: boolean;
  },
  options: { callerAgentId?: string | null } = {},
): Promise<{
  ok: boolean;
  action: AgentManageKind;
  dryRun: boolean;
  agent: AgentTargetSummary | null;
  ambiguousWorkspaces: WorkspaceCandidate[];
  ambiguousAgents: AgentTargetSummary[];
  message: string;
}> {
  const dryRun = input.dryRun === true;
  if (input.action === "detach" || input.action === "cancel" || input.action === "archive") {
    const bulk = await bulkAgentAction(
      paseo,
      store,
      bridge,
      {
        action: input.action,
        agentId: input.agentId,
        query: input.query,
        workspace: input.workspace,
        workspaceId: input.workspaceId,
        includeRunning: input.includeRunning,
        confirm: input.confirm,
        dryRun,
      },
      options,
    );
    const agent = bulk.succeeded[0] ?? bulk.targets[0] ?? null;
    return {
      ok: bulk.ok,
      action: input.action,
      dryRun: bulk.dryRun,
      agent,
      ambiguousWorkspaces: bulk.ambiguousWorkspaces,
      ambiguousAgents: bulk.ambiguousAgents,
      message: bulk.message,
    };
  }

  const [workspaces, agents] = await Promise.all([
    listAllWorkspaces(paseo),
    listAllAgents(paseo),
  ]);
  const workspaceNames = new Map<string, string>();
  for (const ws of workspaces) workspaceNames.set(ws.id, ws.displayLabel);

  const wsRes = resolveWorkspaceFromList(workspaces, {
    workspaceId: input.workspaceId,
    workspace: input.workspace,
  });
  if (wsRes.status === "ambiguous") {
    return {
      ok: false,
      action: input.action,
      dryRun,
      agent: null,
      ambiguousWorkspaces: wsRes.candidates,
      ambiguousAgents: [],
      message: `Workspace "${wsRes.query}" matched multiple workspaces. Specify the exact workspaceId.`,
    };
  }
  if (wsRes.status === "not_found") {
    return {
      ok: false,
      action: input.action,
      dryRun,
      agent: null,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      message: `No workspace matched "${wsRes.query}".`,
    };
  }

  let pool = agents.filter((a) => !a.archivedAt);
  if (wsRes.status === "resolved") {
    pool = pool.filter((a) => a.workspaceId === wsRes.workspace.id);
  }

  const targetQuery = input.agentId?.trim() || input.query?.trim() || "";
  if (!targetQuery) {
    return {
      ok: false,
      action: input.action,
      dryRun,
      agent: null,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      message: `Specify agentId or query for agent action "${input.action}".`,
    };
  }

  const resolved = resolveAgentQuery(pool, targetQuery);
  if (resolved.status === "ambiguous") {
    return {
      ok: false,
      action: input.action,
      dryRun,
      agent: null,
      ambiguousWorkspaces: [],
      ambiguousAgents: resolved.agents.map((a) => toAgentTargetSummary(a, workspaceNames)),
      message: `Query "${targetQuery}" matched multiple agents. Specify the exact agentId.`,
    };
  }
  if (resolved.status === "not_found") {
    return {
      ok: false,
      action: input.action,
      dryRun,
      agent: null,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      message: `No agent matched "${targetQuery}".`,
    };
  }

  const target = resolved.agent;
  const summary = toAgentTargetSummary(target, workspaceNames);

  if (input.action === "focus") {
    if (!dryRun) {
      if (input.openBeside) {
        await bridge.enqueueAction("split_pane", {
          axis: "horizontal",
          agentId: target.id,
        });
      } else {
        await bridge.enqueueAction("select_agent", {
          agentId: target.id,
          ping: true,
          label: target.title ? `Focused "${target.title}"` : "Focused agent",
        });
      }
    }
    return {
      ok: true,
      action: "focus",
      dryRun,
      agent: summary,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      message: dryRun
        ? `Dry run: would focus agent "${target.title ?? target.id}".`
        : `Focused agent "${target.title ?? target.id}".`,
    };
  }

  // action === "rename"
  const nextTitle = input.title?.trim() || "";
  if (!nextTitle) {
    return {
      ok: false,
      action: "rename",
      dryRun,
      agent: summary,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      message: "Provide a non-empty title to rename the agent.",
    };
  }
  if (dryRun) {
    return {
      ok: true,
      action: "rename",
      dryRun: true,
      agent: summary,
      ambiguousWorkspaces: [],
      ambiguousAgents: [],
      message: `Dry run: would rename agent "${target.title ?? target.id}" to "${nextTitle}".`,
    };
  }
  const ref = paseo.agents.ref(target.id) as unknown as {
    update?: (patch: { title?: string }) => Promise<unknown>;
  };
  if (typeof ref.update === "function") {
    try {
      await ref.update({ title: nextTitle });
    } catch (err) {
      return {
        ok: false,
        action: "rename",
        dryRun: false,
        agent: summary,
        ambiguousWorkspaces: [],
        ambiguousAgents: [],
        message: `Could not rename agent "${target.id}": ${formatError(err)}`,
      };
    }
  }
  await bridge.enqueueAction("rename_agent", { agentId: target.id, title: nextTitle });
  return {
    ok: true,
    action: "rename",
    dryRun: false,
    agent: { ...summary, title: nextTitle },
    ambiguousWorkspaces: [],
    ambiguousAgents: [],
    message: `Renamed agent "${target.id}" to "${nextTitle}".`,
  };
}
