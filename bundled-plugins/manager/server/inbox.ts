import type { PaseoApi } from "./context";
import type {
  AgentActionSkip,
  AgentTargetSummary,
  InboxActionKind,
  InboxFilterReason,
  InboxItem,
  InboxPendingPermission,
  InboxReason,
  InboxSummary,
  WorkspaceCandidate,
} from "../shared/contracts";
import type { UiBridge } from "./actions";
import {
  extractParentAgentId,
  isAgentRecordRunning,
  isProtectedManagerRecord,
  listAllWorkspaces,
  listRawAgents,
  resolveWorkspaceFromList,
} from "./agent-ops";
import type { ManagerStore } from "./store";

export interface BuiltInboxState {
  summary: InboxSummary;
  items: InboxItem[];
  working: AgentTargetSummary[];
  waiting: AgentTargetSummary[];
  rawById: Map<string, Record<string, unknown>>;
}

function formatError(err: unknown): string {
  return err instanceof Error ? err.message : String(err ?? "unknown error");
}

function parsePendingPermissions(raw: unknown): InboxPendingPermission[] {
  if (!Array.isArray(raw)) return [];
  const out: InboxPendingPermission[] = [];
  for (const entry of raw) {
    if (!entry || typeof entry !== "object") continue;
    const p = entry as Record<string, unknown>;
    const id = typeof p.id === "string" ? p.id.trim() : "";
    if (!id) continue;
    const actionsRaw = Array.isArray(p.actions) ? p.actions : [];
    const actions: Array<{ id: string; label: string; behavior?: "allow" | "deny" }> = [];
    for (const act of actionsRaw) {
      if (!act || typeof act !== "object") continue;
      const a = act as Record<string, unknown>;
      const actId = typeof a.id === "string" ? a.id.trim() : "";
      const label = typeof a.label === "string" ? a.label.trim() : "";
      if (!actId || !label) continue;
      const behavior =
        a.behavior === "allow" || a.behavior === "deny" ? a.behavior : undefined;
      actions.push({ id: actId, label, ...(behavior ? { behavior } : {}) });
    }
    out.push({
      id,
      kind: typeof p.kind === "string" ? p.kind : "tool",
      name: typeof p.name === "string" ? p.name : "",
      title: typeof p.title === "string" && p.title.trim() ? p.title.trim() : null,
      description:
        typeof p.description === "string" && p.description.trim() ? p.description.trim() : null,
      actions,
    });
  }
  return out;
}

function extractLabels(raw: Record<string, unknown>): Record<string, string> {
  const out: Record<string, string> = {};
  if (raw.labels && typeof raw.labels === "object" && !Array.isArray(raw.labels)) {
    for (const [k, v] of Object.entries(raw.labels as Record<string, unknown>)) {
      if (typeof v === "string") out[k] = v;
    }
  }
  return out;
}

function extractMetadata(raw: Record<string, unknown>): Record<string, unknown> {
  return raw.metadata && typeof raw.metadata === "object" && !Array.isArray(raw.metadata)
    ? (raw.metadata as Record<string, unknown>)
    : {};
}

function agentWaitingCount(raw: Record<string, unknown>): number {
  if (typeof raw.waitingOn === "number" && raw.waitingOn > 0) return raw.waitingOn;
  const bg = raw.backgroundWork as { count?: unknown } | undefined;
  if (bg && typeof bg.count === "number" && bg.count > 0) return bg.count;
  return 0;
}

export function buildInboxStateFromRaw(
  rawAgents: readonly Record<string, unknown>[],
  workspaceNames: ReadonlyMap<string, string>,
  managerAgentId: string | null,
  callerAgentId?: string | null,
): BuiltInboxState {
  const items: InboxItem[] = [];
  const working: AgentTargetSummary[] = [];
  const waiting: AgentTargetSummary[] = [];
  const rawById = new Map<string, Record<string, unknown>>();

  let unreadCount = 0;
  let permissionCount = 0;
  let questionCount = 0;
  let erroredCount = 0;
  let finishedCount = 0;
  let pendingPermissionCount = 0;
  let pendingQuestionCount = 0;

  for (const raw of rawAgents) {
    const id = typeof raw.id === "string" ? raw.id.trim() : "";
    if (!id) continue;
    rawById.set(id, raw);

    const archivedAt =
      typeof raw.archivedAt === "string" && raw.archivedAt.trim() ? raw.archivedAt.trim() : null;
    if (archivedAt) continue;

    const labels = extractLabels(raw);
    const metadata = extractMetadata(raw);
    if (isProtectedManagerRecord({ id, labels, metadata }, managerAgentId, callerAgentId)) {
      continue;
    }

    const title = typeof raw.title === "string" && raw.title.trim() ? raw.title.trim() : null;
    const workspaceId =
      typeof raw.workspaceId === "string" && raw.workspaceId.trim() ? raw.workspaceId.trim() : null;
    const workspaceName = workspaceId ? (workspaceNames.get(workspaceId) ?? null) : null;
    const parentAgentId = extractParentAgentId(raw);
    const status = typeof raw.status === "string" ? raw.status : "unknown";
    const statusLower = status.toLowerCase();
    const provider = typeof raw.provider === "string" ? raw.provider : "";
    const requiresAttention = Boolean(raw.requiresAttention);
    const attentionReason =
      typeof raw.attentionReason === "string" && raw.attentionReason.trim()
        ? raw.attentionReason.trim().toLowerCase()
        : null;
    const attentionTimestamp =
      typeof raw.attentionTimestamp === "string" && raw.attentionTimestamp.trim()
        ? raw.attentionTimestamp.trim()
        : null;
    const lastActivityAt =
      typeof raw.lastActivityAt === "string" && raw.lastActivityAt.trim()
        ? raw.lastActivityAt.trim()
        : typeof raw.updatedAt === "string" && raw.updatedAt.trim()
          ? raw.updatedAt.trim()
          : null;
    const lastError =
      typeof raw.lastError === "string" && raw.lastError.trim() ? raw.lastError.trim() : null;
    const pendingPermissions = parsePendingPermissions(raw.pendingPermissions);
    const waitCount = agentWaitingCount(raw);
    const isRunningStatus = statusLower === "running";

    const summaryTarget: AgentTargetSummary = {
      agentId: id,
      title,
      workspaceId,
      workspaceName,
      parentAgentId,
      status,
      provider,
    };

    const hasQuestion = pendingPermissions.some((p) => p.kind === "question");
    const hasPermission = pendingPermissions.length > 0 || attentionReason === "permission";
    const isErrored =
      statusLower === "error" ||
      statusLower === "failed" ||
      attentionReason === "error" ||
      (Boolean(lastError) && !isRunningStatus);
    const isFinishedUnread =
      !hasPermission &&
      !isErrored &&
      !isRunningStatus &&
      (requiresAttention || attentionReason === "finished");

    let inboxReason: InboxReason | null = null;
    let priority = 3;

    if (hasQuestion) {
      inboxReason = "question";
      priority = 0;
      questionCount += 1;
    } else if (hasPermission) {
      inboxReason = "permission";
      priority = 0;
      permissionCount += 1;
    } else if (isErrored) {
      inboxReason = "errored";
      priority = 1;
      erroredCount += 1;
    } else if (isFinishedUnread) {
      inboxReason = "finished";
      priority = 2;
      finishedCount += 1;
    }

    if (pendingPermissions.length > 0) {
      for (const perm of pendingPermissions) {
        if (perm.kind === "question") pendingQuestionCount += 1;
        else pendingPermissionCount += 1;
      }
    } else if (attentionReason === "permission") {
      pendingPermissionCount += 1;
    }

    if (inboxReason) {
      if (requiresAttention || hasPermission || isErrored) {
        unreadCount += 1;
      }
      items.push({
        agentId: id,
        title,
        workspaceId,
        workspaceName,
        parentAgentId,
        isSubagent: Boolean(parentAgentId),
        reason: inboxReason,
        priority,
        status,
        provider,
        requiresAttention,
        attentionReason,
        attentionTimestamp,
        lastActivityAt,
        lastError,
        pendingPermissions,
      });
    } else if (isRunningStatus) {
      working.push(summaryTarget);
    }

    if (waitCount > 0) {
      waiting.push(summaryTarget);
    }
  }

  items.sort((a, b) => {
    if (a.priority !== b.priority) return a.priority - b.priority;
    const ta = a.attentionTimestamp ?? a.lastActivityAt ?? "";
    const tb = b.attentionTimestamp ?? b.lastActivityAt ?? "";
    if (tb !== ta) return tb.localeCompare(ta);
    return a.agentId.localeCompare(b.agentId);
  });

  return {
    summary: {
      total: items.length,
      unreadCount,
      permissionCount,
      questionCount,
      erroredCount,
      finishedCount,
      workingCount: working.length,
      waitingCount: waiting.length,
      pendingPermissionCount,
      pendingQuestionCount,
    },
    items,
    working,
    waiting,
    rawById,
  };
}

function matchesReasonFilter(item: InboxItem, filter: InboxFilterReason): boolean {
  if (filter === "all") return true;
  if (filter === "needs_input") {
    return item.reason === "permission" || item.reason === "question";
  }
  return item.reason === filter;
}

function summarizeFilteredItems(
  items: readonly InboxItem[],
  workingCount: number,
  waitingCount: number,
): InboxSummary {
  let unreadCount = 0;
  let permissionCount = 0;
  let questionCount = 0;
  let erroredCount = 0;
  let finishedCount = 0;
  let pendingPermissionCount = 0;
  let pendingQuestionCount = 0;

  for (const item of items) {
    if (item.requiresAttention || item.reason === "permission" || item.reason === "question" || item.reason === "errored") {
      unreadCount += 1;
    }
    if (item.reason === "permission") permissionCount += 1;
    else if (item.reason === "question") questionCount += 1;
    else if (item.reason === "errored") erroredCount += 1;
    else if (item.reason === "finished") finishedCount += 1;

    if (item.pendingPermissions.length > 0) {
      for (const p of item.pendingPermissions) {
        if (p.kind === "question") pendingQuestionCount += 1;
        else pendingPermissionCount += 1;
      }
    } else if (item.reason === "permission") {
      pendingPermissionCount += 1;
    }
  }

  return {
    total: items.length,
    unreadCount,
    permissionCount,
    questionCount,
    erroredCount,
    finishedCount,
    workingCount,
    waitingCount,
    pendingPermissionCount,
    pendingQuestionCount,
  };
}

function resolveInboxItemQuery(
  pool: readonly InboxItem[],
  rawQuery: string,
): { status: "resolved"; item: InboxItem } | { status: "ambiguous"; items: InboxItem[] } | { status: "not_found" } {
  const q = rawQuery.trim();
  const qLower = q.toLowerCase();
  const byId = pool.find((item) => item.agentId === q);
  if (byId) return { status: "resolved", item: byId };

  const exactTitle = pool.filter((item) => (item.title ?? "").toLowerCase() === qLower);
  if (exactTitle.length === 1) return { status: "resolved", item: exactTitle[0] };
  if (exactTitle.length > 1) return { status: "ambiguous", items: exactTitle };

  const sub = pool.filter((item) => {
    const title = (item.title ?? "").toLowerCase();
    const ws = (item.workspaceName ?? "").toLowerCase();
    return title.includes(qLower) || ws.includes(qLower) || item.agentId.toLowerCase().startsWith(qLower);
  });
  if (sub.length === 1) return { status: "resolved", item: sub[0] };
  if (sub.length > 1) return { status: "ambiguous", items: sub };

  return { status: "not_found" };
}

function buildQuestionUpdatedInput(
  rawPermission: Record<string, unknown> | undefined,
  answerText: string,
): Record<string, unknown> {
  const baseInput =
    rawPermission?.input &&
    typeof rawPermission.input === "object" &&
    !Array.isArray(rawPermission.input)
      ? { ...(rawPermission.input as Record<string, unknown>) }
      : {};
  const questions = Array.isArray(baseInput.questions) ? baseInput.questions : null;
  if (questions && questions.length > 0) {
    const first = questions[0] as Record<string, unknown>;
    const key =
      typeof first?.question === "string" && first.question.trim()
        ? first.question.trim()
        : typeof first?.header === "string" && first.header.trim()
          ? first.header.trim()
          : "answer";
    const existingAnswers =
      baseInput.answers && typeof baseInput.answers === "object" && !Array.isArray(baseInput.answers)
        ? { ...(baseInput.answers as Record<string, unknown>) }
        : {};
    existingAnswers[key] = answerText;
    return { ...baseInput, answers: existingAnswers };
  }
  return { ...baseInput, answer: answerText };
}

export async function listInboxAction(
  paseo: PaseoApi,
  store: ManagerStore,
  input: {
    reason?: InboxFilterReason;
    workspace?: string;
    workspaceId?: string;
    includeSubagents?: boolean;
    limit?: number;
  } = {},
  options: { callerAgentId?: string | null } = {},
): Promise<{
  ok: boolean;
  workspace: WorkspaceCandidate | null;
  ambiguousWorkspaces: WorkspaceCandidate[];
  summary: InboxSummary;
  items: InboxItem[];
  working: AgentTargetSummary[];
  waiting: AgentTargetSummary[];
  message: string;
}> {
  const [workspaces, rawAgents, managerState] = await Promise.all([
    listAllWorkspaces(paseo),
    listRawAgents(paseo),
    store.loadState(),
  ]);

  const workspaceNames = new Map<string, string>();
  for (const ws of workspaces) workspaceNames.set(ws.id, ws.displayLabel);

  const wsRes = resolveWorkspaceFromList(workspaces, {
    workspaceId: input.workspaceId,
    workspace: input.workspace,
  });
  const emptySummary: InboxSummary = {
    total: 0,
    unreadCount: 0,
    permissionCount: 0,
    questionCount: 0,
    erroredCount: 0,
    finishedCount: 0,
    workingCount: 0,
    waitingCount: 0,
    pendingPermissionCount: 0,
    pendingQuestionCount: 0,
  };
  if (wsRes.status === "ambiguous") {
    const names = wsRes.candidates.map((c) => `${c.displayLabel} (${c.id})`).join(", ");
    return {
      ok: false,
      workspace: null,
      ambiguousWorkspaces: wsRes.candidates,
      summary: emptySummary,
      items: [],
      working: [],
      waiting: [],
      message: `Workspace "${wsRes.query}" matched multiple workspaces: ${names}. Specify the exact workspaceId.`,
    };
  }
  if (wsRes.status === "not_found") {
    return {
      ok: false,
      workspace: null,
      ambiguousWorkspaces: [],
      summary: emptySummary,
      items: [],
      working: [],
      waiting: [],
      message: `No workspace matched "${wsRes.query}".`,
    };
  }

  const resolvedWs = wsRes.status === "resolved" ? wsRes.workspace : null;
  const built = buildInboxStateFromRaw(
    rawAgents,
    workspaceNames,
    managerState.agentId,
    options.callerAgentId,
  );

  const includeSubagents = input.includeSubagents !== false;
  const reasonFilter: InboxFilterReason = input.reason ?? "all";
  let items = built.items;
  let working = built.working;
  let waiting = built.waiting;

  if (resolvedWs) {
    items = items.filter((item) => item.workspaceId === resolvedWs.id);
    working = working.filter((item) => item.workspaceId === resolvedWs.id);
    waiting = waiting.filter((item) => item.workspaceId === resolvedWs.id);
  }
  if (!includeSubagents) {
    items = items.filter((item) => !item.isSubagent);
    working = working.filter((item) => !item.parentAgentId);
    waiting = waiting.filter((item) => !item.parentAgentId);
  }
  const summary = summarizeFilteredItems(items, working.length, waiting.length);
  const filteredItems = items.filter((item) => matchesReasonFilter(item, reasonFilter));
  const limit = Math.max(1, Math.min(200, input.limit ?? 50));
  const sliced = filteredItems.slice(0, limit);

  const scope = resolvedWs ? ` in workspace "${resolvedWs.displayLabel}"` : "";
  const message =
    sliced.length > 0
      ? `Found ${filteredItems.length} inbox item${filteredItems.length === 1 ? "" : "s"}${scope} (${summary.questionCount} question, ${summary.permissionCount} permission, ${summary.erroredCount} errored, ${summary.finishedCount} finished; ${summary.workingCount} working, ${summary.waitingCount} waiting).`
      : `Inbox is clear${scope} (${summary.workingCount} working, ${summary.waitingCount} waiting).`;

  return {
    ok: true,
    workspace: resolvedWs,
    ambiguousWorkspaces: [],
    summary,
    items: sliced,
    working,
    waiting,
    message,
  };
}

export async function inboxActionHandler(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  input: {
    action: InboxActionKind;
    agentId?: string;
    agentIds?: readonly string[];
    query?: string;
    workspace?: string;
    workspaceId?: string;
    reason?: InboxFilterReason;
    all?: boolean;
    openBeside?: boolean;
    includeRunning?: boolean;
    dryRun?: boolean;
    confirm?: boolean;
    requestId?: string;
    behavior?: "allow" | "deny";
    selectedActionId?: string;
    updatedInput?: Record<string, unknown>;
    answerText?: string;
    message?: string;
    interrupt?: boolean;
  },
  options: { callerAgentId?: string | null } = {},
): Promise<{
  ok: boolean;
  action: InboxActionKind;
  dryRun: boolean;
  workspace: WorkspaceCandidate | null;
  ambiguousWorkspaces: WorkspaceCandidate[];
  ambiguousItems: InboxItem[];
  ambiguousPermissions: InboxPendingPermission[];
  openedItem: InboxItem | null;
  targets: InboxItem[];
  succeeded: InboxItem[];
  failed: Array<InboxItem & { error: string }>;
  skipped: AgentActionSkip[];
  summary: InboxSummary | null;
  dispatchedToUi: boolean;
  message: string;
}> {
  const action = input.action;
  const dryRun = input.dryRun === true;

  if (
    action === "open_inbox" ||
    action === "expand_inbox" ||
    action === "collapse_inbox" ||
    action === "expand_working" ||
    action === "collapse_working"
  ) {
    await bridge.enqueueAction("inbox_action", { action });
    const label =
      action === "collapse_inbox"
        ? "Collapsed Inbox section."
        : action === "expand_working"
          ? "Expanded Working section."
          : action === "collapse_working"
            ? "Collapsed Working section."
            : "Expanded Inbox section.";
    return {
      ok: true,
      action,
      dryRun: false,
      workspace: null,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: null,
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      summary: null,
      dispatchedToUi: true,
      message: label,
    };
  }

  const [workspaces, rawAgents, managerState] = await Promise.all([
    listAllWorkspaces(paseo),
    listRawAgents(paseo),
    store.loadState(),
  ]);
  const workspaceNames = new Map<string, string>();
  for (const ws of workspaces) workspaceNames.set(ws.id, ws.displayLabel);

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
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: null,
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      summary: null,
      dispatchedToUi: false,
      message: `Workspace "${wsRes.query}" matched multiple workspaces: ${names}. Specify the exact workspaceId.`,
    };
  }
  if (wsRes.status === "not_found") {
    return {
      ok: false,
      action,
      dryRun,
      workspace: null,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: null,
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      summary: null,
      dispatchedToUi: false,
      message: `No workspace matched "${wsRes.query}".`,
    };
  }

  const resolvedWs = wsRes.status === "resolved" ? wsRes.workspace : null;
  const built = buildInboxStateFromRaw(
    rawAgents,
    workspaceNames,
    managerState.agentId,
    options.callerAgentId,
  );
  const managerAgentId = managerState.agentId;
  const callerAgentId = options.callerAgentId ?? null;

  let scopedItems = built.items;
  let scopedWorking = built.working;
  let scopedWaiting = built.waiting;
  if (resolvedWs) {
    scopedItems = scopedItems.filter((item) => item.workspaceId === resolvedWs.id);
    scopedWorking = scopedWorking.filter((item) => item.workspaceId === resolvedWs.id);
    scopedWaiting = scopedWaiting.filter((item) => item.workspaceId === resolvedWs.id);
  }
  const summary = summarizeFilteredItems(scopedItems, scopedWorking.length, scopedWaiting.length);
  const reasonFilter: InboxFilterReason = input.reason ?? "all";
  const filteredPool = scopedItems.filter((item) => matchesReasonFilter(item, reasonFilter));

  if (action === "next_attention") {
    if (filteredPool.length === 0) {
      await bridge.enqueueAction("inbox_action", { action: "open_inbox" });
      return {
        ok: true,
        action,
        dryRun: false,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: true,
        message: resolvedWs
          ? `No agents need attention in workspace "${resolvedWs.displayLabel}".`
          : "No agents need attention in your Inbox.",
      };
    }

    const currentSelected = bridge.getUiState()?.selectedAgentId ?? null;
    const currentIndex = currentSelected
      ? filteredPool.findIndex((item) => item.agentId === currentSelected)
      : -1;
    const nextItem =
      currentIndex >= 0 && filteredPool.length > 1
        ? filteredPool[(currentIndex + 1) % filteredPool.length]
        : filteredPool[0];

    await bridge.enqueueAction("inbox_action", {
      action: "open_item",
      agentId: nextItem.agentId,
      openBeside: input.openBeside === true,
      expandInbox: true,
    });

    return {
      ok: true,
      action,
      dryRun: false,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: nextItem,
      targets: [nextItem],
      succeeded: [nextItem],
      failed: [],
      skipped: [],
      summary,
      dispatchedToUi: true,
      message: `Opened next inbox item "${nextItem.title ?? nextItem.agentId}" (${nextItem.reason}). ${Math.max(0, filteredPool.length - 1)} other item${filteredPool.length - 1 === 1 ? "" : "s"} in queue.`,
    };
  }

  if (action === "open_item") {
    const query = input.agentId?.trim() || input.query?.trim() || "";
    if (!query) {
      return {
        ok: false,
        action,
        dryRun: false,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: "Specify agentId or query to open an inbox item.",
      };
    }
    const found = resolveInboxItemQuery(filteredPool, query);
    if (found.status === "ambiguous") {
      return {
        ok: false,
        action,
        dryRun: false,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: found.items,
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: `Query "${query}" matched multiple inbox items. Specify an exact agentId.`,
      };
    }
    if (found.status === "not_found") {
      return {
        ok: false,
        action,
        dryRun: false,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: `No inbox item matched "${query}".`,
      };
    }
    await bridge.enqueueAction("inbox_action", {
      action: "open_item",
      agentId: found.item.agentId,
      openBeside: input.openBeside === true,
      expandInbox: true,
    });
    return {
      ok: true,
      action,
      dryRun: false,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: found.item,
      targets: [found.item],
      succeeded: [found.item],
      failed: [],
      skipped: [],
      summary,
      dispatchedToUi: true,
      message: `Opened inbox item "${found.item.title ?? found.item.agentId}" (${found.item.reason}).`,
    };
  }

  if (action === "mark_read") {
    const explicitIds: string[] = [];
    const seenIds = new Set<string>();
    if (input.agentId?.trim()) {
      seenIds.add(input.agentId.trim());
      explicitIds.push(input.agentId.trim());
    }
    for (const id of input.agentIds ?? []) {
      const trimmed = id.trim();
      if (trimmed && !seenIds.has(trimmed)) {
        seenIds.add(trimmed);
        explicitIds.push(trimmed);
      }
    }

    const targets: InboxItem[] = [];
    const skipped: AgentActionSkip[] = [];

    if (explicitIds.length > 0) {
      for (const id of explicitIds) {
        const raw = built.rawById.get(id);
        if (raw) {
          const labels = extractLabels(raw);
          const metadata = extractMetadata(raw);
          if (isProtectedManagerRecord({ id, labels, metadata }, managerAgentId, callerAgentId)) {
            skipped.push({
              agentId: id,
              title: typeof raw.title === "string" ? raw.title : null,
              reason: "protected_manager",
            });
            continue;
          }
        }
        const match = scopedItems.find((item) => item.agentId === id);
        if (match) {
          targets.push(match);
        } else if (raw) {
          // Allow marking read on a non-inbox agent if explicitly requested.
          targets.push({
            agentId: id,
            title: typeof raw.title === "string" ? raw.title : null,
            workspaceId: typeof raw.workspaceId === "string" ? raw.workspaceId : null,
            workspaceName:
              typeof raw.workspaceId === "string"
                ? (workspaceNames.get(raw.workspaceId) ?? null)
                : null,
            parentAgentId: extractParentAgentId(raw),
            isSubagent: Boolean(extractParentAgentId(raw)),
            reason: "finished",
            priority: 2,
            status: typeof raw.status === "string" ? raw.status : "idle",
            provider: typeof raw.provider === "string" ? raw.provider : "",
            requiresAttention: Boolean(raw.requiresAttention),
            attentionReason:
              typeof raw.attentionReason === "string" ? raw.attentionReason : null,
            attentionTimestamp: null,
            lastActivityAt: null,
            lastError: null,
            pendingPermissions: [],
          });
        } else {
          skipped.push({ agentId: id, title: null, reason: "not_found" });
        }
      }
    } else if (input.query?.trim()) {
      const found = resolveInboxItemQuery(filteredPool, input.query.trim());
      if (found.status === "ambiguous") {
        return {
          ok: false,
          action,
          dryRun,
          workspace: resolvedWs,
          ambiguousWorkspaces: [],
          ambiguousItems: found.items,
          ambiguousPermissions: [],
          openedItem: null,
          targets: [],
          succeeded: [],
          failed: [],
          skipped,
          summary,
          dispatchedToUi: false,
          message: `Query "${input.query.trim()}" matched multiple inbox items. Specify an exact agentId.`,
        };
      }
      if (found.status === "not_found") {
        return {
          ok: false,
          action,
          dryRun,
          workspace: resolvedWs,
          ambiguousWorkspaces: [],
          ambiguousItems: [],
          ambiguousPermissions: [],
          openedItem: null,
          targets: [],
          succeeded: [],
          failed: [],
          skipped,
          summary,
          dispatchedToUi: false,
          message: `No inbox item matched "${input.query.trim()}".`,
        };
      }
      targets.push(found.item);
    } else if (input.all || resolvedWs || input.reason) {
      for (const item of filteredPool) {
        if (item.reason === "permission" || item.reason === "question") {
          skipped.push({
            agentId: item.agentId,
            title: item.title,
            reason: "pending_permission_requires_response",
          });
          continue;
        }
        targets.push(item);
      }
    } else {
      return {
        ok: false,
        action,
        dryRun,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: "Specify agentId, query, workspace, reason, or all: true to mark inbox items as read.",
      };
    }

    if (dryRun) {
      return {
        ok: true,
        action,
        dryRun: true,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets,
        succeeded: [],
        failed: [],
        skipped,
        summary,
        dispatchedToUi: false,
        message: `Dry run: would mark ${targets.length} inbox item${targets.length === 1 ? "" : "s"} as read.`,
      };
    }

    if (targets.length === 0) {
      const protectedOnly = skipped.some((s) => s.reason === "protected_manager");
      return {
        ok: !protectedOnly && explicitIds.length === 0,
        action,
        dryRun: false,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped,
        summary,
        dispatchedToUi: false,
        message: protectedOnly
          ? "Refused to modify the Manager agent itself."
          : "No eligible inbox items to mark as read.",
      };
    }

    const succeeded: InboxItem[] = [];
    const failed: Array<InboxItem & { error: string }> = [];
    const fallbackIds: string[] = [];

    for (const item of targets) {
      const ref = paseo.agents.ref(item.agentId) as unknown as {
        clearAttention?: () => Promise<unknown>;
      };
      if (typeof ref.clearAttention !== "function") {
        fallbackIds.push(item.agentId);
        continue;
      }
      try {
        await ref.clearAttention();
        succeeded.push(item);
      } catch (err) {
        failed.push({ ...item, error: formatError(err) });
      }
    }

    let dispatchedToUi = false;
    if (fallbackIds.length > 0) {
      await bridge.enqueueAction("inbox_action", {
        action: "mark_read",
        agentIds: fallbackIds,
        alreadyExecuted: false,
      });
      dispatchedToUi = true;
    } else if (succeeded.length > 0) {
      await bridge.enqueueAction("inbox_action", {
        action: "mark_read",
        agentIds: succeeded.map((s) => s.agentId),
        alreadyExecuted: true,
        summary: `Marked ${succeeded.length} inbox item${succeeded.length === 1 ? "" : "s"} as read`,
      });
    }

    return {
      ok: failed.length === 0 && (succeeded.length > 0 || dispatchedToUi),
      action,
      dryRun: false,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: null,
      targets,
      succeeded,
      failed,
      skipped,
      summary,
      dispatchedToUi,
      message: `Marked ${succeeded.length} inbox item${succeeded.length === 1 ? "" : "s"} as read${failed.length > 0 ? `; ${failed.length} failed` : ""}${skipped.length > 0 ? `; ${skipped.length} skipped` : ""}.`,
    };
  }

  if (action === "archive_finished") {
    const includeRunning = input.includeRunning === true;
    const targets: InboxItem[] = [];
    const skipped: AgentActionSkip[] = [];

    // Check explicit IDs or scan scoped inbox items.
    const explicitIds: string[] = [];
    if (input.agentId?.trim()) explicitIds.push(input.agentId.trim());
    for (const id of input.agentIds ?? []) {
      const trimmed = id.trim();
      if (trimmed && !explicitIds.includes(trimmed)) explicitIds.push(trimmed);
    }

    if (explicitIds.length > 0) {
      for (const id of explicitIds) {
        const raw = built.rawById.get(id);
        if (!raw) {
          skipped.push({ agentId: id, title: null, reason: "not_found" });
          continue;
        }
        const labels = extractLabels(raw);
        const metadata = extractMetadata(raw);
        if (isProtectedManagerRecord({ id, labels, metadata }, managerAgentId, callerAgentId)) {
          skipped.push({
            agentId: id,
            title: typeof raw.title === "string" ? raw.title : null,
            reason: "protected_manager",
          });
          continue;
        }
        const item = scopedItems.find((i) => i.agentId === id);
        if (!item) {
          if (isAgentRecordRunning(raw) && !includeRunning) {
            skipped.push({
              agentId: id,
              title: typeof raw.title === "string" ? raw.title : null,
              reason: "running_requires_include_running",
            });
          } else {
            skipped.push({
              agentId: id,
              title: typeof raw.title === "string" ? raw.title : null,
              reason: "not_in_inbox_finished",
            });
          }
          continue;
        }
        if (item.reason === "permission" || item.reason === "question") {
          skipped.push({
            agentId: item.agentId,
            title: item.title,
            reason: "pending_permission_requires_response",
          });
          continue;
        }
        if (isAgentRecordRunning(raw) && !includeRunning) {
          skipped.push({
            agentId: item.agentId,
            title: item.title,
            reason: "running_requires_include_running",
          });
          continue;
        }
        targets.push(item);
      }
    } else {
      // Also record protected Manager agent if it somehow matches the workspace inbox criteria.
      for (const raw of rawAgents) {
        const id = typeof raw.id === "string" ? raw.id.trim() : "";
        if (!id || raw.archivedAt) continue;
        const labels = extractLabels(raw);
        const metadata = extractMetadata(raw);
        if (!isProtectedManagerRecord({ id, labels, metadata }, managerAgentId, callerAgentId)) {
          continue;
        }
        if (resolvedWs && raw.workspaceId !== resolvedWs.id) continue;
        if (raw.requiresAttention) {
          skipped.push({
            agentId: id,
            title: typeof raw.title === "string" ? raw.title : null,
            reason: "protected_manager",
          });
        }
      }

      for (const item of scopedItems) {
        const raw = built.rawById.get(item.agentId);
        if (item.reason !== "finished") {
          skipped.push({
            agentId: item.agentId,
            title: item.title,
            reason:
              item.reason === "permission" || item.reason === "question"
                ? "pending_permission_requires_response"
                : `inbox_reason_${item.reason}`,
          });
          continue;
        }
        if (raw && isAgentRecordRunning(raw) && !includeRunning) {
          skipped.push({
            agentId: item.agentId,
            title: item.title,
            reason: "running_requires_include_running",
          });
          continue;
        }
        targets.push(item);
      }
    }

    const scope = resolvedWs ? ` in workspace "${resolvedWs.displayLabel}"` : " in Inbox";

    if (dryRun || (targets.length > 0 && input.confirm !== true)) {
      return {
        ok: dryRun,
        action,
        dryRun,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets,
        succeeded: [],
        failed: [],
        skipped,
        summary,
        dispatchedToUi: false,
        message: !dryRun ? "Use confirm: true to archive these items." :
          targets.length > 0
            ? `Dry run: would archive ${targets.length} finished inbox item${targets.length === 1 ? "" : "s"}${scope}.`
            : `Dry run: no finished inbox items to archive${scope}.`,
      };
    }

    if (targets.length === 0) {
      const blocked = skipped.some(
        (s) => s.reason === "protected_manager" || s.reason === "running_requires_include_running",
      );
      return {
        ok: explicitIds.length === 0 && !blocked,
        action,
        dryRun: false,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped,
        summary,
        dispatchedToUi: false,
        message: `No finished inbox items to archive${scope}.`,
      };
    }

    const succeeded: InboxItem[] = [];
    const failed: Array<InboxItem & { error: string }> = [];
    const fallbackIds: string[] = [];

    for (const item of targets) {
      const ref = paseo.agents.ref(item.agentId) as unknown as {
        archive?: () => Promise<unknown>;
      };
      if (typeof ref.archive !== "function") {
        fallbackIds.push(item.agentId);
        continue;
      }
      try {
        await ref.archive();
        succeeded.push(item);
      } catch (err) {
        failed.push({ ...item, error: formatError(err) });
      }
    }

    let dispatchedToUi = false;
    if (fallbackIds.length > 0) {
      await bridge.enqueueAction("inbox_action", {
        action: "archive_finished",
        confirm: true,
        agentIds: fallbackIds,
        workspaceId: resolvedWs?.id ?? null,
        alreadyExecuted: false,
      });
      dispatchedToUi = true;
    } else if (succeeded.length > 0) {
      await bridge.enqueueAction("inbox_action", {
        action: "archive_finished",
        confirm: true,
        agentIds: succeeded.map((s) => s.agentId),
        workspaceId: resolvedWs?.id ?? null,
        alreadyExecuted: true,
        summary: `Archived ${succeeded.length} finished inbox item${succeeded.length === 1 ? "" : "s"}`,
      });
    }

    return {
      ok: failed.length === 0 && (succeeded.length > 0 || dispatchedToUi),
      action,
      dryRun: false,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: null,
      targets,
      succeeded,
      failed,
      skipped,
      summary,
      dispatchedToUi,
      message: `Archived ${succeeded.length} finished inbox item${succeeded.length === 1 ? "" : "s"}${scope}${failed.length > 0 ? `; ${failed.length} failed` : ""}${skipped.length > 0 ? `; ${skipped.length} skipped` : ""}.`,
    };
  }

  // respond_permission | answer_question
  const needsInputPool = scopedItems.filter(
    (item) =>
      item.pendingPermissions.length > 0 &&
      (action === "answer_question"
        ? item.pendingPermissions.some((p) => p.kind === "question")
        : true),
  );
  const query = input.agentId?.trim() || input.query?.trim() || "";
  let targetItem: InboxItem | null = null;

  if (query) {
    const found = resolveInboxItemQuery(needsInputPool, query);
    if (found.status === "ambiguous") {
      return {
        ok: false,
        action,
        dryRun,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: found.items,
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: `Query "${query}" matched multiple agents awaiting input. Specify agentId.`,
      };
    }
    if (found.status === "not_found") {
      return {
        ok: false,
        action,
        dryRun,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: `No pending ${action === "answer_question" ? "question" : "permission"} found for "${query}".`,
      };
    }
    targetItem = found.item;
  } else if (needsInputPool.length === 1) {
    targetItem = needsInputPool[0];
  } else if (needsInputPool.length > 1) {
    return {
      ok: false,
      action,
      dryRun,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: needsInputPool,
      ambiguousPermissions: [],
      openedItem: null,
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      summary,
      dispatchedToUi: false,
      message: "Multiple agents have pending permissions or questions. Specify agentId or query.",
    };
  } else {
    return {
      ok: false,
      action,
      dryRun,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: null,
      targets: [],
      succeeded: [],
      failed: [],
      skipped: [],
      summary,
      dispatchedToUi: false,
      message: `No pending ${action === "answer_question" ? "questions" : "permissions"} in Inbox.`,
    };
  }

  const candidatePerms =
    action === "answer_question"
      ? targetItem.pendingPermissions.filter((p) => p.kind === "question")
      : targetItem.pendingPermissions;
  const requestedPermId = input.requestId?.trim() || "";
  let targetPerm: InboxPendingPermission | null = null;
  if (requestedPermId) {
    targetPerm = candidatePerms.find((p) => p.id === requestedPermId) ?? null;
    if (!targetPerm) {
      return {
        ok: false,
        action,
        dryRun,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: candidatePerms,
        openedItem: null,
        targets: [targetItem],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: `Permission request "${requestedPermId}" was not found on agent "${targetItem.title ?? targetItem.agentId}".`,
      };
    }
  } else if (candidatePerms.length === 1) {
    targetPerm = candidatePerms[0];
  } else {
    return {
      ok: false,
      action,
      dryRun,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: candidatePerms,
      openedItem: null,
      targets: [targetItem],
      succeeded: [],
      failed: [],
      skipped: [],
      summary,
      dispatchedToUi: false,
      message: `Agent "${targetItem.title ?? targetItem.agentId}" has multiple pending requests. Specify requestId.`,
    };
  }

  let behavior: "allow" | "deny";
  if (input.behavior) {
    behavior = input.behavior;
  } else if (action === "answer_question") {
    behavior = "allow";
  } else {
    const matchedAction = input.selectedActionId
      ? targetPerm.actions.find((a) => a.id === input.selectedActionId)
      : undefined;
    if (matchedAction?.behavior) {
      behavior = matchedAction.behavior;
    } else {
      return {
        ok: false,
        action,
        dryRun,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [targetPerm],
        openedItem: null,
        targets: [targetItem],
        succeeded: [],
        failed: [],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: "Specify behavior ('allow' or 'deny') when responding to a pending permission.",
      };
    }
  }
  const rawAgent = built.rawById.get(targetItem.agentId);
  const rawPerms = Array.isArray(rawAgent?.pendingPermissions)
    ? (rawAgent?.pendingPermissions as Array<Record<string, unknown>>)
    : [];
  const rawPerm = rawPerms.find((p) => p.id === targetPerm.id);

  let updatedInput = input.updatedInput;
  if (!updatedInput && input.answerText?.trim() && behavior === "allow") {
    updatedInput = buildQuestionUpdatedInput(rawPerm, input.answerText.trim());
  }

  if (action === "answer_question" && behavior === "allow" && !updatedInput && !input.selectedActionId) {
    return {
      ok: false,
      action,
      dryRun,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [targetPerm],
      openedItem: null,
      targets: [targetItem],
      succeeded: [],
      failed: [],
      skipped: [],
      summary,
      dispatchedToUi: false,
      message: "Provide answerText, updatedInput, or selectedActionId to answer a pending question.",
    };
  }

  if (dryRun || input.confirm !== true) {
    return {
      ok: dryRun,
      action,
      dryRun,
      workspace: resolvedWs,
      ambiguousWorkspaces: [],
      ambiguousItems: [],
      ambiguousPermissions: [],
      openedItem: null,
      targets: [targetItem],
      succeeded: [],
      failed: [],
      skipped: [],
      summary,
      dispatchedToUi: false,
      message: !dryRun ? "Use confirm: true to send the response." : `Dry run: would send "${behavior}" for request "${targetPerm.title ?? targetPerm.id}" on "${targetItem.title ?? targetItem.agentId}".`,
    };
  }

  const responsePayload: Record<string, unknown> =
    behavior === "allow"
      ? {
          behavior: "allow",
          ...(input.selectedActionId ? { selectedActionId: input.selectedActionId } : {}),
          ...(updatedInput ? { updatedInput } : {}),
        }
      : {
          behavior: "deny",
          ...(input.selectedActionId ? { selectedActionId: input.selectedActionId } : {}),
          ...(input.message ? { message: input.message } : {}),
          ...(input.interrupt !== undefined ? { interrupt: input.interrupt } : {}),
        };

  const ref = paseo.agents.ref(targetItem.agentId) as unknown as {
    respondToPermission?: (args: {
      requestId: string;
      response: Record<string, unknown>;
    }) => Promise<unknown>;
  };

  let dispatchedToUi = false;
  if (typeof ref.respondToPermission === "function") {
    try {
      await ref.respondToPermission({
        requestId: targetPerm.id,
        response: responsePayload,
      });
    } catch (err) {
      return {
        ok: false,
        action,
        dryRun: false,
        workspace: resolvedWs,
        ambiguousWorkspaces: [],
        ambiguousItems: [],
        ambiguousPermissions: [],
        openedItem: null,
        targets: [targetItem],
        succeeded: [],
        failed: [{ ...targetItem, error: formatError(err) }],
        skipped: [],
        summary,
        dispatchedToUi: false,
        message: `Could not respond to pending request "${targetPerm.id}": ${formatError(err)}`,
      };
    }
    await bridge.enqueueAction("inbox_action", {
      action: "respond_permission",
      confirm: true,
      agentId: targetItem.agentId,
      requestId: targetPerm.id,
      alreadyExecuted: true,
      summary: `${behavior === "allow" ? "Approved" : "Denied"} request on "${targetItem.title ?? targetItem.agentId}"`,
    });
  } else {
    await bridge.enqueueAction("inbox_action", {
      action: "respond_permission",
      confirm: true,
      agentId: targetItem.agentId,
      requestId: targetPerm.id,
      behavior,
      ...(input.selectedActionId ? { selectedActionId: input.selectedActionId } : {}),
      ...(updatedInput ? { updatedInput } : {}),
      ...(input.message ? { message: input.message } : {}),
      alreadyExecuted: false,
    });
    dispatchedToUi = true;
  }

  return {
    ok: true,
    action,
    dryRun: false,
    workspace: resolvedWs,
    ambiguousWorkspaces: [],
    ambiguousItems: [],
    ambiguousPermissions: [],
    openedItem: null,
    targets: [targetItem],
    succeeded: [targetItem],
    failed: [],
    skipped: [],
    summary,
    dispatchedToUi,
    message: `${behavior === "allow" ? "Approved" : "Denied"} "${targetPerm.title ?? targetPerm.id}" on "${targetItem.title ?? targetItem.agentId}".`,
  };
}
