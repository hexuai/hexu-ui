import type { PaseoApi } from "./context";
import type {
  AgentTargetSummary,
  SpydrActionKind,
  SpydrDepthInput,
  SpydrDraft,
  SpydrMerge,
  SpydrPreset,
  SpydrRole,
  SpydrRoleModels,
  SpydrRunSummary,
  SpydrSettings,
  SpydrSettingsPatch,
  SpydrStateSnapshot,
  SpydrStatusFilter,
  SpydrSummary,
  SpydrTaskSummary,
  WorkspaceCandidate,
} from "../shared/contracts";
import type { UiBridge } from "./actions";
import {
  extractParentAgentId,
  listAllWorkspaces,
  listRawAgents,
  resolveWorkspaceFromList,
} from "./agent-ops";

const HIVE_TITLE_PREFIX = "hive ";
const MAX_DERIVED_TITLE_CHARS = 120;

export function emptySpydrSummary(): SpydrSummary {
  return {
    totalRuns: 0,
    activeRuns: 0,
    awaitingApprovalCount: 0,
    pausedRuns: 0,
    failedRuns: 0,
    closedRuns: 0,
    activeCallCount: 0,
    queuedCallCount: 0,
    totalTasks: 0,
  };
}

export function isRunActive(run: Pick<SpydrRunSummary, "status" | "paused">): boolean {
  if (run.paused) return false;
  return (
    run.status !== "closed" &&
    run.status !== "failed" &&
    run.status !== "awaiting_approval"
  );
}

export function summarizeSpydrRuns(runs: readonly SpydrRunSummary[]): SpydrSummary {
  let activeRuns = 0;
  let awaitingApprovalCount = 0;
  let pausedRuns = 0;
  let failedRuns = 0;
  let closedRuns = 0;
  let activeCallCount = 0;
  let queuedCallCount = 0;
  let totalTasks = 0;

  for (const run of runs) {
    totalTasks += run.taskCount;
    activeCallCount += run.activeCallCount;
    queuedCallCount += run.queuedCallCount;
    if (run.status === "awaiting_approval") awaitingApprovalCount += 1;
    else if (run.status === "failed") failedRuns += 1;
    else if (run.status === "closed") closedRuns += 1;
    else if (run.paused) pausedRuns += 1;
    else activeRuns += 1;
  }

  return {
    totalRuns: runs.length,
    activeRuns,
    awaitingApprovalCount,
    pausedRuns,
    failedRuns,
    closedRuns,
    activeCallCount,
    queuedCallCount,
    totalTasks,
  };
}

export function enrichSpydrRuns(
  runs: readonly SpydrRunSummary[],
  workspaceNames: ReadonlyMap<string, string>,
): SpydrRunSummary[] {
  return runs.map((run) => ({
    ...run,
    workspaceName:
      run.workspaceId && workspaceNames.has(run.workspaceId)
        ? (workspaceNames.get(run.workspaceId) ?? null)
        : (run.workspaceName ?? null),
  }));
}

export function extractFallbackSpydrAgents(
  rawAgents: readonly Record<string, unknown>[],
  workspaceNames: ReadonlyMap<string, string>,
): AgentTargetSummary[] {
  const out: AgentTargetSummary[] = [];
  for (const raw of rawAgents) {
    const id = typeof raw.id === "string" ? raw.id.trim() : "";
    if (!id) continue;
    if (typeof raw.archivedAt === "string" && raw.archivedAt.trim()) continue;
    const title = typeof raw.title === "string" && raw.title.trim() ? raw.title.trim() : null;
    if (!title || !title.toLowerCase().startsWith(HIVE_TITLE_PREFIX)) continue;
    const workspaceId =
      typeof raw.workspaceId === "string" && raw.workspaceId.trim() ? raw.workspaceId.trim() : null;
    out.push({
      agentId: id,
      title,
      workspaceId,
      workspaceName: workspaceId ? (workspaceNames.get(workspaceId) ?? null) : null,
      parentAgentId: extractParentAgentId(raw),
      status: typeof raw.status === "string" ? raw.status : "unknown",
      provider: typeof raw.provider === "string" ? raw.provider : "",
    });
  }
  return out;
}

export function buildSpydrContextSection(
  spydrState: SpydrStateSnapshot | null,
  workspaceNames: ReadonlyMap<string, string>,
  fallbackAgents: readonly AgentTargetSummary[],
): {
  uiConnected: boolean;
  enabled: boolean;
  elsewhere: boolean;
  screen: "run" | "new" | "settings" | null;
  activeRunId: number | null;
  selectedTaskId: number | null;
  summary: SpydrSummary;
  settings: SpydrSettings | null;
  draft: SpydrDraft | null;
  runs: SpydrRunSummary[];
  fallbackAgents: AgentTargetSummary[];
} {
  if (!spydrState) {
    return {
      uiConnected: false,
      enabled: true,
      elsewhere: false,
      screen: null,
      activeRunId: null,
      selectedTaskId: null,
      summary: emptySpydrSummary(),
      settings: null,
      draft: null,
      runs: [],
      fallbackAgents: [...fallbackAgents],
    };
  }

  const runs = enrichSpydrRuns(spydrState.runs, workspaceNames);
  const computed = summarizeSpydrRuns(runs);
  const summary: SpydrSummary = {
    ...computed,
    totalRuns: Math.max(computed.totalRuns, spydrState.totalRunCount),
    totalTasks: Math.max(computed.totalTasks, spydrState.totalTaskCount),
    awaitingApprovalCount: Math.max(
      computed.awaitingApprovalCount,
      spydrState.awaitingApprovalCount,
    ),
    activeCallCount: Math.max(computed.activeCallCount, spydrState.activeCallCount),
    queuedCallCount: Math.max(computed.queuedCallCount, spydrState.queuedCallCount),
  };

  return {
    uiConnected: true,
    enabled: spydrState.enabled,
    elsewhere: spydrState.elsewhere,
    screen: spydrState.screen,
    activeRunId: spydrState.activeRunId,
    selectedTaskId: spydrState.selectedTaskId,
    summary,
    settings: spydrState.settings ?? null,
    draft: spydrState.draft ?? null,
    runs,
    fallbackAgents: [...fallbackAgents],
  };
}

function matchesRunStatusFilter(run: SpydrRunSummary, filter: SpydrStatusFilter): boolean {
  switch (filter) {
    case "all":
      return true;
    case "active":
      return isRunActive(run);
    case "awaiting_approval":
      return run.status === "awaiting_approval";
    case "paused":
      return run.paused && run.status !== "closed" && run.status !== "failed";
    case "failed":
      return run.status === "failed";
    case "closed":
      return run.status === "closed";
  }
}

function runMatchesQuery(run: SpydrRunSummary, queryLower: string): boolean {
  if (!queryLower) return true;
  if (String(run.id) === queryLower) return true;
  if (run.title.toLowerCase().includes(queryLower)) return true;
  if (run.description.toLowerCase().includes(queryLower)) return true;
  if ((run.workspaceName ?? "").toLowerCase().includes(queryLower)) return true;
  return run.tasks.some((t) => t.title.toLowerCase().includes(queryLower));
}

function resolveRunFromPool(
  runs: readonly SpydrRunSummary[],
  input: { runId?: number; query?: string },
):
  | { status: "resolved"; run: SpydrRunSummary }
  | { status: "ambiguous"; runs: SpydrRunSummary[] }
  | { status: "not_found"; query: string }
  | { status: "none" } {
  if (typeof input.runId === "number") {
    const found = runs.find((r) => r.id === input.runId);
    if (found) return { status: "resolved", run: found };
    return { status: "not_found", query: `#${input.runId}` };
  }

  const rawQuery = input.query?.trim() || "";
  if (!rawQuery) return { status: "none" };
  const qLower = rawQuery.toLowerCase();

  const numericId = /^\d+$/.test(rawQuery) ? Number(rawQuery) : null;
  if (numericId !== null) {
    const byNum = runs.find((r) => r.id === numericId);
    if (byNum) return { status: "resolved", run: byNum };
  }

  const exact = runs.filter((r) => r.title.toLowerCase() === qLower);
  if (exact.length === 1) return { status: "resolved", run: exact[0] };
  if (exact.length > 1) return { status: "ambiguous", runs: exact };

  const partial = runs.filter((r) => runMatchesQuery(r, qLower));
  if (partial.length === 1) return { status: "resolved", run: partial[0] };
  if (partial.length > 1) return { status: "ambiguous", runs: partial };

  return { status: "not_found", query: rawQuery };
}

function findTaskInRuns(
  runs: readonly SpydrRunSummary[],
  taskId: number,
): { run: SpydrRunSummary; task: SpydrTaskSummary } | null {
  for (const run of runs) {
    const found = run.tasks.find((t) => t.id === taskId);
    if (found) return { run, task: found };
  }
  return null;
}

function resolveTaskQueryInRuns(
  runs: readonly SpydrRunSummary[],
  rawQuery: string,
  runId?: number,
):
  | { status: "resolved"; run: SpydrRunSummary; task: SpydrTaskSummary }
  | { status: "ambiguous"; tasks: SpydrTaskSummary[] }
  | { status: "not_found" } {
  const scope = typeof runId === "number" ? runs.filter((r) => r.id === runId) : runs;
  const qLower = rawQuery.trim().toLowerCase();
  if (!qLower) return { status: "not_found" };

  const matches: Array<{ run: SpydrRunSummary; task: SpydrTaskSummary }> = [];
  for (const run of scope) {
    for (const task of run.tasks) {
      if (task.title.toLowerCase() === qLower) {
        matches.push({ run, task });
      }
    }
  }
  if (matches.length === 1) return { status: "resolved", ...matches[0] };
  if (matches.length > 1) return { status: "ambiguous", tasks: matches.map((m) => m.task) };

  const partial: Array<{ run: SpydrRunSummary; task: SpydrTaskSummary }> = [];
  for (const run of scope) {
    for (const task of run.tasks) {
      if (task.title.toLowerCase().includes(qLower) || String(task.id) === qLower) {
        partial.push({ run, task });
      }
    }
  }
  if (partial.length === 1) return { status: "resolved", ...partial[0] };
  if (partial.length > 1) return { status: "ambiguous", tasks: partial.map((m) => m.task) };
  return { status: "not_found" };
}

export function deriveTitleAndDescription(input: {
  title?: string;
  description?: string;
  prompt?: string;
}): { title: string; description: string } {
  const explicitTitle = input.title?.trim() ?? "";
  const explicitDescription = input.description?.trim() ?? "";
  const prompt = input.prompt?.trim() ?? "";

  if (explicitTitle) {
    return {
      title: explicitTitle.slice(0, 200),
      description: (explicitDescription || prompt).slice(0, 8000),
    };
  }
  if (!prompt) {
    return { title: "", description: explicitDescription.slice(0, 8000) };
  }

  const firstLine =
    prompt
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find((line) => line.length > 0) ?? prompt;
  const cleanFirst = firstLine.replace(/^#+\s*/, "").trim();
  const title =
    cleanFirst.length > MAX_DERIVED_TITLE_CHARS
      ? `${cleanFirst.slice(0, MAX_DERIVED_TITLE_CHARS - 3).trimEnd()}...`
      : cleanFirst;
  const description = explicitDescription || prompt;
  return {
    title,
    description: description.slice(0, 8000),
  };
}

function collectSettingsPatch(input: {
  minSubtasks?: number;
  maxSubtasks?: number;
  maxDepth?: SpydrDepthInput | null;
  workers?: number;
  merge?: SpydrMerge;
  reviewRetries?: number;
  approveRoot?: boolean;
  concurrency?: number;
  timeoutMinutes?: number;
  agentRetries?: number;
  maxTasks?: number | null;
  keepChats?: boolean;
  provider?: string;
  model?: string | null;
  roleModels?: SpydrRoleModels;
}): SpydrSettingsPatch {
  const patch: SpydrSettingsPatch = {};
  if (input.minSubtasks !== undefined) patch.minSubtasks = input.minSubtasks;
  if (input.maxSubtasks !== undefined) patch.maxSubtasks = input.maxSubtasks;
  if (input.maxDepth !== undefined) patch.maxDepth = input.maxDepth;
  if (input.workers !== undefined) patch.workers = input.workers;
  if (input.merge !== undefined) patch.merge = input.merge;
  if (input.reviewRetries !== undefined) patch.reviewRetries = input.reviewRetries;
  if (input.approveRoot !== undefined) patch.approveRoot = input.approveRoot;
  if (input.concurrency !== undefined) patch.concurrency = input.concurrency;
  if (input.timeoutMinutes !== undefined) patch.timeoutMinutes = input.timeoutMinutes;
  if (input.agentRetries !== undefined) patch.agentRetries = input.agentRetries;
  if (input.maxTasks !== undefined) patch.maxTasks = input.maxTasks;
  if (input.keepChats !== undefined) patch.keepChats = input.keepChats;
  if (input.provider !== undefined && input.provider.trim()) patch.provider = input.provider.trim();
  if (input.model !== undefined) {
    patch.model = input.model === null ? null : input.model.trim() || null;
  }
  if (input.roleModels !== undefined && Object.keys(input.roleModels).length > 0) {
    patch.roleModels = input.roleModels;
  }
  return patch;
}

export async function listSpydrAction(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: {
    status?: SpydrStatusFilter;
    workspace?: string;
    workspaceId?: string;
    query?: string;
    includeTasks?: boolean;
    limit?: number;
  } = {},
): Promise<{
  ok: boolean;
  uiConnected: boolean;
  enabled: boolean;
  elsewhere: boolean;
  screen: "run" | "new" | "settings" | null;
  activeRunId: number | null;
  selectedTaskId: number | null;
  workspace: WorkspaceCandidate | null;
  ambiguousWorkspaces: WorkspaceCandidate[];
  summary: SpydrSummary;
  settings: SpydrSettings | null;
  draft: SpydrDraft | null;
  runs: SpydrRunSummary[];
  fallbackAgents: AgentTargetSummary[];
  message: string;
}> {
  const [workspaces, rawAgents] = await Promise.all([
    listAllWorkspaces(paseo),
    listRawAgents(paseo).catch(() => []),
  ]);
  const workspaceNames = new Map<string, string>();
  for (const ws of workspaces) workspaceNames.set(ws.id, ws.displayLabel);

  const wsRes = resolveWorkspaceFromList(workspaces, {
    workspaceId: input.workspaceId,
    workspace: input.workspace,
  });

  const spydrState = bridge.getUiState()?.hive ?? null;
  const fallbackAgents = extractFallbackSpydrAgents(rawAgents, workspaceNames);

  if (wsRes.status === "ambiguous") {
    const names = wsRes.candidates.map((c) => `${c.displayLabel} (${c.id})`).join(", ");
    return {
      ok: false,
      uiConnected: Boolean(spydrState),
      enabled: spydrState?.enabled ?? true,
      elsewhere: spydrState?.elsewhere ?? false,
      screen: spydrState?.screen ?? null,
      activeRunId: spydrState?.activeRunId ?? null,
      selectedTaskId: spydrState?.selectedTaskId ?? null,
      workspace: null,
      ambiguousWorkspaces: wsRes.candidates,
      summary: emptySpydrSummary(),
      settings: spydrState?.settings ?? null,
      draft: spydrState?.draft ?? null,
      runs: [],
      fallbackAgents,
      message: `Workspace "${wsRes.query}" matched multiple workspaces: ${names}. Specify the exact workspaceId.`,
    };
  }
  if (wsRes.status === "not_found") {
    return {
      ok: false,
      uiConnected: Boolean(spydrState),
      enabled: spydrState?.enabled ?? true,
      elsewhere: spydrState?.elsewhere ?? false,
      screen: spydrState?.screen ?? null,
      activeRunId: spydrState?.activeRunId ?? null,
      selectedTaskId: spydrState?.selectedTaskId ?? null,
      workspace: null,
      ambiguousWorkspaces: [],
      summary: emptySpydrSummary(),
      settings: spydrState?.settings ?? null,
      draft: spydrState?.draft ?? null,
      runs: [],
      fallbackAgents,
      message: `No workspace matched "${wsRes.query}".`,
    };
  }

  const resolvedWs = wsRes.status === "resolved" ? wsRes.workspace : null;
  const section = buildSpydrContextSection(spydrState, workspaceNames, fallbackAgents);

  let runs = section.runs;
  let scopedFallback = section.fallbackAgents;
  if (resolvedWs) {
    runs = runs.filter((run) => run.workspaceId === resolvedWs.id);
    scopedFallback = scopedFallback.filter((agent) => agent.workspaceId === resolvedWs.id);
  }

  const summary = resolvedWs ? summarizeSpydrRuns(runs) : section.summary;
  const statusFilter: SpydrStatusFilter = input.status ?? "all";
  const qLower = input.query?.trim().toLowerCase() ?? "";
  let filtered = runs.filter(
    (run) => matchesRunStatusFilter(run, statusFilter) && runMatchesQuery(run, qLower),
  );

  const limit = Math.max(1, Math.min(50, input.limit ?? 20));
  const includeTasks = input.includeTasks !== false;
  filtered = filtered.slice(0, limit).map((run) => (includeTasks ? run : { ...run, tasks: [] }));

  const scope = resolvedWs ? ` in workspace "${resolvedWs.displayLabel}"` : "";
  let message: string;
  if (!section.uiConnected) {
    message =
      scopedFallback.length > 0
        ? `No live hexu Hive snapshot received yet, but found ${scopedFallback.length} live Hive agent${scopedFallback.length === 1 ? "" : "s"}${scope}.`
        : "No live hexu Hive snapshot received yet. Open hexu or call manager_hive_action({ action: 'open_hive' }).";
  } else if (!section.enabled) {
    message = "Hive is currently disabled in hexu Settings -> Plugins.";
  } else if (section.elsewhere) {
    message = "Another hexu window currently runs Hive for this daemon.";
  } else if (filtered.length === 0) {
    message = `No Hive runs matched${scope} (${summary.totalRuns} total run${summary.totalRuns === 1 ? "" : "s"}).`;
  } else {
    message = `Found ${filtered.length} Hive run${filtered.length === 1 ? "" : "s"}${scope} (${summary.activeRuns} active, ${summary.awaitingApprovalCount} awaiting approval, ${summary.pausedRuns} paused, ${summary.failedRuns} failed, ${summary.closedRuns} closed; ${summary.activeCallCount} agent${summary.activeCallCount === 1 ? "" : "s"} at work).`;
  }

  return {
    ok: true,
    uiConnected: section.uiConnected,
    enabled: section.enabled,
    elsewhere: section.elsewhere,
    screen: section.screen,
    activeRunId: section.activeRunId,
    selectedTaskId: section.selectedTaskId,
    workspace: resolvedWs,
    ambiguousWorkspaces: [],
    summary,
    settings: section.settings,
    draft: section.draft,
    runs: filtered,
    fallbackAgents: scopedFallback,
    message,
  };
}

export interface SpydrActionInput {
  action: SpydrActionKind;
  workspace?: string;
  workspaceId?: string;
  runId?: number;
  taskId?: number;
  query?: string;
  title?: string;
  description?: string;
  prompt?: string;
  depth?: SpydrDepthInput;
  forceSplit?: boolean;
  preset?: SpydrPreset;
  provider?: string;
  model?: string | null;
  roleModels?: SpydrRoleModels;
  workers?: number;
  merge?: SpydrMerge;
  concurrency?: number;
  minSubtasks?: number;
  maxSubtasks?: number;
  maxDepth?: SpydrDepthInput | null;
  maxTasks?: number | null;
  approveRoot?: boolean;
  keepChats?: boolean;
  reviewRetries?: number;
  agentRetries?: number;
  timeoutMinutes?: number;
  notes?: string;
  agentId?: string;
  role?: SpydrRole;
  openBeside?: boolean;
  mode?: "hive" | "tree";
  followAgents?: boolean;
  fitView?: boolean;
  showActivity?: boolean;
  confirm?: boolean;
  dryRun?: boolean;
}

export interface SpydrActionResult {
  ok: boolean;
  action: SpydrActionKind;
  dryRun: boolean;
  requiresConfirmation: boolean;
  workspace: WorkspaceCandidate | null;
  ambiguousWorkspaces: WorkspaceCandidate[];
  run: SpydrRunSummary | null;
  task: SpydrTaskSummary | null;
  ambiguousRuns: SpydrRunSummary[];
  ambiguousTasks: SpydrTaskSummary[];
  preview: Record<string, unknown> | null;
  dispatchedToUi: boolean;
  message: string;
}

function baseResult(
  action: SpydrActionKind,
  overrides: Partial<SpydrActionResult> & { ok: boolean; message: string },
): SpydrActionResult {
  return {
    action,
    dryRun: false,
    requiresConfirmation: false,
    workspace: null,
    ambiguousWorkspaces: [],
    run: null,
    task: null,
    ambiguousRuns: [],
    ambiguousTasks: [],
    preview: null,
    dispatchedToUi: false,
    ...overrides,
  };
}

export async function spydrActionHandler(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: SpydrActionInput,
): Promise<SpydrActionResult> {
  const action = input.action;
  const dryRun = input.dryRun === true;
  const uiState = bridge.getUiState();
  const spydrState = uiState?.hive ?? null;

  const [workspaces] = await Promise.all([listAllWorkspaces(paseo)]);
  const workspaceNames = new Map<string, string>();
  for (const ws of workspaces) workspaceNames.set(ws.id, ws.displayLabel);
  const runs = spydrState ? enrichSpydrRuns(spydrState.runs, workspaceNames) : [];

  const wsRes = resolveWorkspaceFromList(workspaces, {
    workspaceId: input.workspaceId,
    workspace: input.workspace,
  });
  if (wsRes.status === "ambiguous") {
    const names = wsRes.candidates.map((c) => `${c.displayLabel} (${c.id})`).join(", ");
    return baseResult(action, {
      ok: false,
      dryRun,
      ambiguousWorkspaces: wsRes.candidates,
      message: `Workspace "${wsRes.query}" matched multiple workspaces: ${names}. Specify the exact workspaceId.`,
    });
  }
  if (wsRes.status === "not_found") {
    return baseResult(action, {
      ok: false,
      dryRun,
      message: `No workspace matched "${wsRes.query}".`,
    });
  }
  const resolvedWs = wsRes.status === "resolved" ? wsRes.workspace : null;

  if (spydrState && !spydrState.enabled && action !== "open_settings") {
    return baseResult(action, {
      ok: false,
      dryRun,
      workspace: resolvedWs,
      message:
        "Hive is currently disabled in hexu. Enable it in Settings -> Plugins (or via manager_ui_action) first.",
    });
  }

  const requiresLock =
    action === "start_run" ||
    action === "pause_run" ||
    action === "resume_run" ||
    action === "stop_run" ||
    action === "retry_run" ||
    action === "approve_run" ||
    action === "reject_run" ||
    action === "delete_run" ||
    action === "clear_completed" ||
    action === "update_settings" ||
    action === "apply_preset";
  if (spydrState?.elsewhere && requiresLock) {
    return baseResult(action, {
      ok: false,
      dryRun,
      workspace: resolvedWs,
      message:
        "Another hexu window currently owns the Hive lock for this daemon. Close that window before modifying Hive runs.",
    });
  }

  if (!dryRun && input.confirm !== true && ["start_run", "retry_run", "stop_run", "approve_run", "reject_run"].includes(action)) {
    return baseResult(action, { ok: false, requiresConfirmation: true, message: "Use confirm: true to " + action + "." });
  }
  if (dryRun && !["start_run", "stop_run", "delete_run", "clear_completed", "update_settings", "apply_preset", "set_view_mode"].includes(action)) {
    return baseResult(action, { ok: true, dryRun, message: "Would perform " + action + "." });
  }

  if (action === "open_hive") {
    const payload: Record<string, unknown> = { action: "open_hive" };
    if (resolvedWs) payload.workspaceId = resolvedWs.id;
    await bridge.enqueueAction("hive_action", payload);
    return baseResult(action, {
      ok: true,
      workspace: resolvedWs,
      dispatchedToUi: true,
      message: resolvedWs
        ? `Opened Hive on workspace "${resolvedWs.displayLabel}".`
        : "Opened Hive.",
    });
  }

  if (action === "open_settings") {
    await bridge.enqueueAction("hive_action", { action: "open_settings" });
    return baseResult(action, {
      ok: true,
      dispatchedToUi: true,
      message: "Opened Hive settings.",
    });
  }

  if (action === "new_run") {
    const { title, description } = deriveTitleAndDescription(input);
    const payload: Record<string, unknown> = { action: "new_run" };
    if (resolvedWs) payload.workspaceId = resolvedWs.id;
    if (title) payload.title = title;
    if (description) payload.description = description;
    if (input.depth !== undefined) payload.depth = input.depth;
    if (input.forceSplit !== undefined) payload.forceSplit = input.forceSplit;
    await bridge.enqueueAction("hive_action", payload);
    return baseResult(action, {
      ok: true,
      workspace: resolvedWs,
      dispatchedToUi: true,
      message: resolvedWs
        ? `Opened Hive new-task form for workspace "${resolvedWs.displayLabel}".`
        : "Opened Hive new-task form.",
    });
  }

  if (action === "start_run") {
    const { title, description } = deriveTitleAndDescription(input);
    if (!title) {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: resolvedWs,
        message: "Provide a title or prompt to start a Hive run.",
      });
    }

    const targetWs = resolvedWs;
    if (!targetWs) {
      return baseResult(action, {
        ok: false,
        dryRun,
        message: "Specify a workspace by name or workspaceId to start a Hive run.",
      });
    }
    if (!targetWs.directory.trim()) {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: targetWs,
        message: `Workspace "${targetWs.displayLabel}" has no working directory configured.`,
      });
    }

    const settingsPatch = collectSettingsPatch(input);
    const preview: Record<string, unknown> = {
      title,
      description,
      workspaceId: targetWs.id,
      workspaceName: targetWs.displayLabel,
      cwd: targetWs.directory,
      ...(input.depth !== undefined ? { depth: input.depth } : {}),
      ...(input.forceSplit !== undefined ? { forceSplit: input.forceSplit } : {}),
      ...(input.preset ? { preset: input.preset } : {}),
      ...(Object.keys(settingsPatch).length > 0 ? { settings: settingsPatch } : {}),
    };

    if (dryRun) {
      return baseResult(action, {
        ok: true,
        dryRun: true,
        workspace: targetWs,
        preview,
        dispatchedToUi: false,
        message: `Dry run: would start Hive run "${title}" in workspace "${targetWs.displayLabel}".`,
      });
    }

    const payload: Record<string, unknown> = {
      action: "start_run",
      confirm: true,
      title,
      description,
      workspaceId: targetWs.id,
      cwd: targetWs.directory,
    };
    if (input.depth !== undefined) payload.depth = input.depth;
    if (input.forceSplit !== undefined) payload.forceSplit = input.forceSplit;
    if (input.preset) payload.preset = input.preset;
    if (Object.keys(settingsPatch).length > 0) payload.settings = settingsPatch;

    await bridge.enqueueAction("hive_action", payload);
    return baseResult(action, {
      ok: true,
      workspace: targetWs,
      preview,
      dispatchedToUi: true,
      message: `Started Hive run "${title}" in workspace "${targetWs.displayLabel}".`,
    });
  }

  if (action === "apply_preset") {
    if (!input.preset) {
      return baseResult(action, {
        ok: false,
        message:
          "Specify preset: 'quality', 'value', 'auto_mix', 'independent_review', or 'single_model'.",
      });
    }
    if (dryRun) {
      return baseResult(action, {
        ok: true,
        dryRun: true,
        preview: { preset: input.preset },
        dispatchedToUi: false,
        message: `Dry run: would apply Hive model preset "${input.preset}".`,
      });
    }
    await bridge.enqueueAction("hive_action", {
      action: "apply_preset",
      preset: input.preset,
    });
    return baseResult(action, {
      ok: true,
      preview: { preset: input.preset },
      dispatchedToUi: true,
      message: `Applied Hive model preset "${input.preset}".`,
    });
  }

  if (action === "update_settings") {
    const settingsPatch = collectSettingsPatch(input);
    if (!input.preset && Object.keys(settingsPatch).length === 0) {
      return baseResult(action, {
        ok: false,
        message:
          "Provide at least one Hive setting (such as concurrency, workers, merge, maxDepth, maxSubtasks, minSubtasks, maxTasks, approveRoot, keepChats, provider, model, roleModels) or a preset.",
      });
    }
    const preview: Record<string, unknown> = {
      ...(input.preset ? { preset: input.preset } : {}),
      ...(Object.keys(settingsPatch).length > 0 ? { settings: settingsPatch } : {}),
    };
    if (dryRun) {
      return baseResult(action, {
        ok: true,
        dryRun: true,
        preview,
        dispatchedToUi: false,
        message: "Dry run: would update Hive settings.",
      });
    }
    await bridge.enqueueAction("hive_action", {
      action: "update_settings",
      ...(input.preset ? { preset: input.preset } : {}),
      settings: settingsPatch,
    });
    return baseResult(action, {
      ok: true,
      preview,
      dispatchedToUi: true,
      message: "Updated Hive settings.",
    });
  }

  if (action === "set_view_mode") {
    if (
      input.mode === undefined &&
      input.followAgents === undefined &&
      input.fitView === undefined &&
      input.showActivity === undefined
    ) {
      return baseResult(action, {
        ok: false,
        message: "Provide at least one of mode ('hive' | 'tree'), followAgents, fitView, or showActivity.",
      });
    }
    const payload: Record<string, unknown> = { action: "set_view_mode" };
    if (input.mode !== undefined) payload.mode = input.mode;
    if (input.followAgents !== undefined) payload.followAgents = input.followAgents;
    if (input.fitView !== undefined) payload.fitView = input.fitView;
    if (input.showActivity !== undefined) payload.showActivity = input.showActivity;
    await bridge.enqueueAction("hive_action", payload);
    return baseResult(action, {
      ok: true,
      dispatchedToUi: true,
      message: "Updated Hive view controls.",
    });
  }

  if (action === "clear_completed") {
    const closedRuns = runs.filter((r) => r.status === "closed");
    if (spydrState && closedRuns.length === 0) {
      return baseResult(action, {
        ok: true,
        dryRun,
        preview: { closedRunIds: [] },
        dispatchedToUi: false,
        message: "No completed Hive runs to clear.",
      });
    }
    const preview = {
      closedRunIds: closedRuns.map((r) => r.id),
      closedRunTitles: closedRuns.map((r) => r.title),
      count: closedRuns.length,
    };
    if (dryRun) {
      return baseResult(action, {
        ok: true,
        dryRun: true,
        preview,
        dispatchedToUi: false,
        message: `Dry run: would clear ${closedRuns.length} completed Hive run${closedRuns.length === 1 ? "" : "s"}.`,
      });
    }
    if (!input.confirm) {
      return baseResult(action, {
        ok: false,
        requiresConfirmation: true,
        preview,
        dispatchedToUi: false,
        message: `Clearing completed Hive runs permanently deletes ${spydrState ? `${closedRuns.length} completed run${closedRuns.length === 1 ? "" : "s"}` : "all completed runs"}. Re-run with confirm: true to proceed.`,
      });
    }
    await bridge.enqueueAction("hive_action", {
      action: "clear_completed",
      confirm: true,
    });
    return baseResult(action, {
      ok: true,
      preview,
      dispatchedToUi: true,
      message: spydrState
        ? `Cleared ${closedRuns.length} completed Hive run${closedRuns.length === 1 ? "" : "s"}.`
        : "Requested clearing completed Hive runs.",
    });
  }

  const scopedRuns = resolvedWs ? runs.filter((r) => r.workspaceId === resolvedWs.id) : runs;

  if (action === "focus_task") {
    if (typeof input.taskId === "number") {
      const found = findTaskInRuns(scopedRuns, input.taskId);
      if (spydrState && !found) {
        return baseResult(action, {
          ok: false,
          workspace: resolvedWs,
          message: `No Hive task #${input.taskId} was found.`,
        });
      }
      await bridge.enqueueAction("hive_action", {
        action: "focus_task",
        taskId: input.taskId,
        ...(found ? { runId: found.run.id } : input.runId ? { runId: input.runId } : {}),
      });
      return baseResult(action, {
        ok: true,
        workspace: resolvedWs,
        run: found?.run ?? null,
        task: found?.task ?? null,
        dispatchedToUi: true,
        message: found
          ? `Focused Hive task "${found.task.title}" (#${found.task.id}).`
          : `Focused Hive task #${input.taskId}.`,
      });
    }

    const q = input.query?.trim() || "";
    if (!q) {
      return baseResult(action, {
        ok: false,
        workspace: resolvedWs,
        message: "Provide taskId or query to focus a Hive task.",
      });
    }
    if (!spydrState) {
      return baseResult(action, {
        ok: false,
        workspace: resolvedWs,
        message: "No live hexu Hive snapshot available to search tasks by query. Pass an explicit taskId.",
      });
    }
    const taskRes = resolveTaskQueryInRuns(scopedRuns, q, input.runId);
    if (taskRes.status === "ambiguous") {
      return baseResult(action, {
        ok: false,
        workspace: resolvedWs,
        ambiguousTasks: taskRes.tasks,
        message: `Task query "${q}" matched multiple Hive tasks. Specify the exact taskId.`,
      });
    }
    if (taskRes.status === "not_found") {
      return baseResult(action, {
        ok: false,
        workspace: resolvedWs,
        message: `No Hive task matched "${q}".`,
      });
    }
    await bridge.enqueueAction("hive_action", {
      action: "focus_task",
      taskId: taskRes.task.id,
      runId: taskRes.run.id,
    });
    return baseResult(action, {
      ok: true,
      workspace: resolvedWs,
      run: taskRes.run,
      task: taskRes.task,
      dispatchedToUi: true,
      message: `Focused Hive task "${taskRes.task.title}" (#${taskRes.task.id}).`,
    });
  }

  if (action === "open_agent") {
    if (input.agentId?.trim()) {
      const agentId = input.agentId.trim();
      await bridge.enqueueAction("hive_action", {
        action: "open_agent",
        agentId,
        openBeside: input.openBeside === true,
      });
      return baseResult(action, {
        ok: true,
        workspace: resolvedWs,
        dispatchedToUi: true,
        message: `Opened Hive agent chat ${agentId}.`,
      });
    }

    let targetRun: SpydrRunSummary | null = null;
    let targetTask: SpydrTaskSummary | null = null;

    if (typeof input.taskId === "number") {
      const found = findTaskInRuns(scopedRuns, input.taskId);
      if (spydrState && !found) {
        return baseResult(action, {
          ok: false,
          workspace: resolvedWs,
          message: `No Hive task #${input.taskId} was found.`,
        });
      }
      targetRun = found?.run ?? null;
      targetTask = found?.task ?? null;
    } else if (typeof input.runId === "number" || input.query?.trim()) {
      const runRes = resolveRunFromPool(scopedRuns, { runId: input.runId, query: input.query });
      if (runRes.status === "ambiguous") {
        return baseResult(action, {
          ok: false,
          workspace: resolvedWs,
          ambiguousRuns: runRes.runs,
          message: `Query "${input.query}" matched multiple Hive runs. Specify the exact runId.`,
        });
      }
      if (runRes.status === "not_found" && spydrState) {
        return baseResult(action, {
          ok: false,
          workspace: resolvedWs,
          message: `No Hive run matched "${runRes.query}".`,
        });
      }
      if (runRes.status === "resolved") targetRun = runRes.run;
    } else if (spydrState?.activeRunId) {
      targetRun = scopedRuns.find((r) => r.id === spydrState.activeRunId) ?? null;
    } else if (scopedRuns.length === 1) {
      targetRun = scopedRuns[0];
    }

    let resolvedAgentId: string | null = null;
    const candidateTasks = targetTask ? [targetTask] : (targetRun?.tasks ?? []);
    for (const task of candidateTasks) {
      const matchingCall = task.activeCalls.find(
        (c) => (!input.role || c.role === input.role) && Boolean(c.agentId),
      );
      if (matchingCall) {
        resolvedAgentId = matchingCall.agentId;
        targetTask = task;
        break;
      }
    }
    if (!resolvedAgentId) {
      const failedTask = candidateTasks.find((t) => Boolean(t.failedChat));
      if (failedTask?.failedChat) {
        resolvedAgentId = failedTask.failedChat;
        targetTask = failedTask;
      }
    }

    if (spydrState && !resolvedAgentId) {
      return baseResult(action, {
        ok: false,
        workspace: resolvedWs,
        run: targetRun,
        task: targetTask,
        message: "No active or failed Hive agent chat was found for that target.",
      });
    }

    const payload: Record<string, unknown> = {
      action: "open_agent",
      openBeside: input.openBeside === true,
    };
    if (resolvedAgentId) payload.agentId = resolvedAgentId;
    if (targetTask) payload.taskId = targetTask.id;
    else if (typeof input.taskId === "number") payload.taskId = input.taskId;
    if (targetRun) payload.runId = targetRun.id;
    else if (typeof input.runId === "number") payload.runId = input.runId;
    if (input.role) payload.role = input.role;

    await bridge.enqueueAction("hive_action", payload);
    return baseResult(action, {
      ok: true,
      workspace: resolvedWs,
      run: targetRun,
      task: targetTask,
      dispatchedToUi: true,
      message: resolvedAgentId
        ? `Opened Hive agent chat ${resolvedAgentId}.`
        : "Requested opening the Hive agent chat.",
    });
  }

  // Remaining actions operate on a run (or taskId for pause/resume/stop/retry/delete):
  // focus_run, pause_run, resume_run, stop_run, retry_run, approve_run, reject_run, delete_run.
  const allowsTaskId =
    action === "pause_run" ||
    action === "resume_run" ||
    action === "stop_run" ||
    action === "retry_run" ||
    action === "delete_run";

  let targetTaskId: number | null = null;
  let targetRun: SpydrRunSummary | null = null;
  let targetTask: SpydrTaskSummary | null = null;

  if (allowsTaskId && typeof input.taskId === "number") {
    const found = findTaskInRuns(scopedRuns, input.taskId);
    if (spydrState && !found) {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: resolvedWs,
        message: `No Spydr task #${input.taskId} was found.`,
      });
    }
    targetTaskId = input.taskId;
    targetRun = found?.run ?? null;
    targetTask = found?.task ?? null;
  } else if (typeof input.runId === "number" || input.query?.trim()) {
    if (spydrState) {
      const runRes = resolveRunFromPool(scopedRuns, { runId: input.runId, query: input.query });
      if (runRes.status === "ambiguous") {
        return baseResult(action, {
          ok: false,
          dryRun,
          workspace: resolvedWs,
          ambiguousRuns: runRes.runs,
          message: `Query "${input.query}" matched multiple Hive runs. Specify the exact runId.`,
        });
      }
      if (runRes.status === "not_found") {
        return baseResult(action, {
          ok: false,
          dryRun,
          workspace: resolvedWs,
          message: `No Hive run matched "${runRes.query}".`,
        });
      }
      if (runRes.status === "resolved") {
        targetRun = runRes.run;
        targetTaskId = runRes.run.id;
      }
    } else if (typeof input.runId === "number") {
      targetTaskId = input.runId;
    } else {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: resolvedWs,
        message: "No live hexu Hive snapshot available to resolve runs by query. Pass an explicit runId.",
      });
    }
  } else {
    // No explicit target: infer safely only for non-delete actions when unambiguous.
    if (action === "delete_run") {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: resolvedWs,
        message: "Specify runId, taskId, or query to delete a Hive run or task.",
      });
    }
    if (!spydrState) {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: resolvedWs,
        message: "Specify runId (or open Hive so live run state is available).",
      });
    }

    let candidates: SpydrRunSummary[];
    if (action === "approve_run" || action === "reject_run") {
      candidates = scopedRuns.filter((r) => r.status === "awaiting_approval");
    } else if (action === "retry_run") {
      candidates = scopedRuns.filter((r) => r.status === "failed");
    } else if (action === "resume_run") {
      candidates = scopedRuns.filter(
        (r) => r.paused && r.status !== "closed" && r.status !== "failed",
      );
    } else if (action === "stop_run" || action === "pause_run") {
      const active = scopedRuns.filter((r) => isRunActive(r));
      const activeSelected = active.find((r) => r.id === spydrState.activeRunId);
      candidates = activeSelected ? [activeSelected] : active;
    } else {
      const selected = scopedRuns.find((r) => r.id === spydrState.activeRunId);
      candidates = selected ? [selected] : scopedRuns;
    }

    if (candidates.length === 0) {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: resolvedWs,
        message: `No matching Hive run found for action "${action}".`,
      });
    }
    if (candidates.length > 1) {
      return baseResult(action, {
        ok: false,
        dryRun,
        workspace: resolvedWs,
        ambiguousRuns: candidates,
        message: `Multiple Hive runs match action "${action}". Specify the exact runId.`,
      });
    }
    targetRun = candidates[0];
    targetTaskId = candidates[0].id;
  }

  if (targetTaskId === null) {
    return baseResult(action, {
      ok: false,
      dryRun,
      workspace: resolvedWs,
      message: `Could not resolve a Hive target for action "${action}".`,
    });
  }

  const label = targetTask
    ? `"${targetTask.title}" (#${targetTask.id})`
    : targetRun
      ? `"${targetRun.title}" (#${targetRun.id})`
      : `#${targetTaskId}`;

  if ((action === "approve_run" || action === "reject_run") && targetRun && targetRun.status !== "awaiting_approval") {
    return baseResult(action, {
      ok: false,
      workspace: resolvedWs,
      run: targetRun,
      message: `Hive run ${label} is "${targetRun.status}", not awaiting approval.`,
    });
  }

  if (action === "delete_run") {
    const preview = {
      taskId: targetTaskId,
      runId: targetRun?.id ?? targetTaskId,
      title: targetTask?.title ?? targetRun?.title ?? null,
      taskCount: targetTask ? 1 + targetTask.childIds.length : (targetRun?.taskCount ?? 1),
    };
    if (dryRun) {
      return baseResult(action, {
        ok: true,
        dryRun: true,
        workspace: resolvedWs,
        run: targetRun,
        task: targetTask,
        preview,
        dispatchedToUi: false,
        message: `Dry run: would delete Hive ${targetTask && targetTask.parentId !== null ? "task" : "run"} ${label} and stop its agents.`,
      });
    }
    if (!input.confirm) {
      return baseResult(action, {
        ok: false,
        requiresConfirmation: true,
        workspace: resolvedWs,
        run: targetRun,
        task: targetTask,
        preview,
        dispatchedToUi: false,
        message: `Deleting Hive ${targetTask && targetTask.parentId !== null ? "task" : "run"} ${label} stops its agents and permanently removes it. Re-run with confirm: true to proceed.`,
      });
    }
    await bridge.enqueueAction("hive_action", {
      action: "delete_run",
      taskId: targetTaskId,
      confirm: true,
    });
    return baseResult(action, {
      ok: true,
      workspace: resolvedWs,
      run: targetRun,
      task: targetTask,
      preview,
      dispatchedToUi: true,
      message: `Deleted Hive ${targetTask && targetTask.parentId !== null ? "task" : "run"} ${label}.`,
    });
  }

  if (action === "stop_run" && dryRun) {
    const preview = {
      taskId: targetTaskId,
      runId: targetRun?.id ?? targetTaskId,
      activeCallCount: targetRun?.activeCallCount ?? 0,
      queuedCallCount: targetRun?.queuedCallCount ?? 0,
    };
    return baseResult(action, {
      ok: true,
      dryRun: true,
      workspace: resolvedWs,
      run: targetRun,
      task: targetTask,
      preview,
      dispatchedToUi: false,
      message: `Dry run: would pause Hive run ${label} and cancel its active agents.`,
    });
  }

  const payload: Record<string, unknown> = {
    action,
    ...(input.confirm === true ? { confirm: true } : {}),
    ...(action === "focus_run" || action === "approve_run" || action === "reject_run"
      ? { runId: targetTaskId }
      : { taskId: targetTaskId }),
  };
  if (action === "reject_run" && input.notes?.trim()) {
    payload.notes = input.notes.trim();
  }

  await bridge.enqueueAction("hive_action", payload);

  const verbMap: Record<string, string> = {
    focus_run: "Focused Hive run",
    pause_run: "Paused Hive",
    resume_run: "Resumed Hive",
    stop_run: "Stopped active agents and paused Hive",
    retry_run: "Retried failed tasks in Hive",
    approve_run: "Approved Hive run",
    reject_run: "Sent back Hive run for rework",
  };
  return baseResult(action, {
    ok: true,
    workspace: resolvedWs,
    run: targetRun,
    task: targetTask,
    dispatchedToUi: true,
    message: `${verbMap[action] ?? "Updated Hive"} ${label}.`,
  });
}
