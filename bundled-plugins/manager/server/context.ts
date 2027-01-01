import { arch, freemem, hostname, loadavg, platform, totalmem, uptime } from "node:os";
import type { PluginServerContext, PluginServerHost } from "@getpaseo/plugin/server";

export type PaseoApi = PluginServerContext["api"];
export type PaseoScheduleCreateOptions = Parameters<PaseoApi["schedules"]["create"]>[0];
export type PaseoScheduleUpdateOptions = Parameters<PaseoApi["schedules"]["update"]>[1];
import { uiStateSnapshotSchema } from "../shared/contracts";
import type { UiBridge } from "./actions";
import { agentSnapshot, extractParentAgentId } from "./agent-ops";
import { buildInboxStateFromRaw } from "./inbox";
import { listSortieSessions, type CommandRunner } from "./sortie-bridge";
import { buildSpydrContextSection, extractFallbackSpydrAgents } from "./spydr";
import type { ManagerStore } from "./store";

export interface ContextSnapshotOptions {
  includeSortie?: boolean;
  includeSchedules?: boolean;
  includeTerminals?: boolean;
  includeProcesses?: boolean;
  includeHive?: boolean;
  memoryLimit?: number;
  sortieRunner?: CommandRunner;
  signal?: AbortSignal;
}

function settled<T>(result: PromiseSettledResult<T>, fallback: T): { value: T; error?: string } {
  if (result.status === "fulfilled") return { value: result.value };
  const message =
    result.reason instanceof Error ? result.reason.message : String(result.reason ?? "unknown error");
  return { value: fallback, error: message };
}

export async function buildContextSnapshot(
  deps: {
    paseo: PaseoApi;
    host: PluginServerHost;
    store: ManagerStore;
    bridge: UiBridge;
  },
  options: ContextSnapshotOptions = {},
): Promise<Record<string, unknown>> {
  const includeSortie = options.includeSortie !== false;
  const includeSchedules = options.includeSchedules !== false;
  const includeTerminals = options.includeTerminals !== false;
  const includeProcesses = options.includeProcesses !== false;
  const includeHive = options.includeHive !== false;
  const memoryLimit = Math.max(0, Math.min(30, options.memoryLimit ?? 12));

  const [
    workspacesRes,
    projectsRes,
    agentsRes,
    configRes,
    providersRes,
    terminalsRes,
    schedulesRes,
    sortieRes,
    state,
    memoriesRes,
    liveRes,
  ] = await Promise.allSettled([
    deps.paseo.workspaces.list({ page: { limit: 100 } }),
    deps.paseo.projects.list(),
    deps.paseo.agents.list({ page: { limit: 150 } }),
    deps.paseo.config.get(),
    deps.paseo.providers.listAvailable(),
    includeTerminals ? deps.paseo.terminals.list() : Promise.resolve(null),
    includeSchedules ? deps.paseo.schedules.list() : Promise.resolve(null),
    includeSortie
      ? listSortieSessions({
          runner: options.sortieRunner,
          timeoutMs: 8_000,
          signal: options.signal,
        })
      : Promise.resolve(null),
    deps.store.loadState(),
    memoryLimit > 0
      ? deps.store.listMemories({ limit: memoryLimit })
      : Promise.resolve({ entries: [], totalCount: 0 }),
    deps.bridge.request("settings", { action: "context", includeHive }),
  ]);

  const errors: Record<string, string> = {};

  const wsData = settled(workspacesRes, { entries: [], pageInfo: { hasMore: false } } as never);
  if (wsData.error) errors.workspaces = wsData.error;
  const workspaces = wsData.value.entries ?? [];
  const projData = settled(projectsRes, { entries: [] } as never);
  if (projData.error) errors.projects = projData.error;
  const projects = Array.isArray(projData.value)
    ? projData.value
    : ((projData.value as { entries?: unknown[]; projects?: unknown[] }).entries ??
        (projData.value as { projects?: unknown[] }).projects ?? []);
  const agentsData = settled(agentsRes, { entries: [] } as never);
  if (agentsData.error) errors.agents = agentsData.error;
  const agents = (agentsData.value.entries ?? []).map(agentSnapshot);
  const workspaceNames = new Map<string, string>();
  for (const raw of workspaces) {
    const ws = raw as Record<string, unknown>;
    const id = typeof ws.id === "string" ? ws.id : "";
    if (!id) continue;
    const name = String(ws.name || ws.title || id);
    const project = typeof ws.projectDisplayName === "string" ? ws.projectDisplayName : "";
    workspaceNames.set(id, project && project.toLowerCase() !== name.toLowerCase() ? `${project} / ${name}` : name);
  }
  const managerState = state.status === "fulfilled" ? state.value : null;
  const inboxState = buildInboxStateFromRaw(agents, workspaceNames, managerState?.agentId ?? null);
  const live = liveRes.status === "fulfilled" && liveRes.value.ok
    ? uiStateSnapshotSchema.safeParse(liveRes.value.data) : null;
  const uiState = live?.success ? live.data : deps.bridge.getUiState(includeHive);
  if (!live?.success) errors.uiState = "Live hexu unavailable. UI state may be stale.";
  const { hive, tabGroups, installedPlugins, ...uiSummary } = uiState ?? {};
  const hiveSection = includeHive
    ? buildSpydrContextSection(
        hive ?? null,
        workspaceNames,
        extractFallbackSpydrAgents(agents, workspaceNames),
      )
    : null;

  const cfgData = settled(configRes, null as never);
  if (cfgData.error) errors.config = cfgData.error;
  const daemonConfig = (cfgData.value as { config?: Record<string, unknown> } | null)?.config ?? null;
  const rawPlugins = (daemonConfig?.plugins as Record<string, Record<string, unknown>> | undefined) ?? {};
  const plugins = installedPlugins ?? Object.entries(rawPlugins)
    .map(([id, entry]) => ({
      id,
      enabled: entry?.enabled !== false,
      required: entry?.required === true,
    }))
    .sort((a, b) => a.id.localeCompare(b.id));

  const provData = settled(providersRes, null as never);
  if (provData.error) errors.providers = provData.error;
  const providers = (provData.value as { providers?: unknown[] } | null)?.providers ?? [];

  let terminals: unknown[] = [];
  if (includeTerminals) {
    const termData = settled(terminalsRes, null as never);
    if (termData.error) errors.terminals = termData.error;
    const list =
      (termData.value as { terminals?: unknown[]; entries?: unknown[] } | null)?.terminals ??
      (termData.value as { entries?: unknown[] } | null)?.entries ??
      [];
    terminals = list.map((raw) => {
      const t = raw as Record<string, unknown>;
      return {
        id: t.id ?? "",
        workspaceId: t.workspaceId ?? null,
        title: t.title ?? t.name ?? "",
        isScript: Boolean(t.isScript),
        createdAt: t.createdAt ?? null,
      };
    });
  }

  let schedules: unknown[] = [];
  if (includeSchedules) {
    const schedData = settled(schedulesRes, null as never);
    if (schedData.error) errors.schedules = schedData.error;
    const list = Array.isArray(schedData.value) ? schedData.value : [];
    schedules = list.map((raw) => {
      const s = raw as Record<string, unknown>;
      return {
        id: s.id ?? "",
        name: s.name ?? "",
        paused: s.status === "paused" || Boolean(s.paused),
        cron: s.cron ?? s.schedule ?? (s.cadence as { expression?: string })?.expression ?? null,
        nextRunAt: s.nextRunAt ?? null,
        lastRunStatus: s.lastRunStatus ?? null,
      };
    });
  }

  const sortieData = includeSortie ? settled(sortieRes, null) : { value: null };
  const memData = memoriesRes.status === "fulfilled" ? memoriesRes.value : { entries: [], totalCount: 0 };

  const memUsage = includeProcesses ? process.memoryUsage() : null;
  const hostInfo = {
    id: deps.host.id,
    label: deps.host.label,
    hostname: hostname(),
    platform: platform(),
    arch: arch(),
    osUptimeSeconds: Math.floor(uptime()),
    ...(memUsage
      ? {
          loadavg: loadavg().map((n) => Math.round(n * 100) / 100),
          memoryBytes: { total: totalmem(), free: freemem() },
          pluginProcess: {
            pid: process.pid,
            uptimeSeconds: Math.floor(process.uptime()),
            rssBytes: memUsage.rss,
            heapUsedBytes: memUsage.heapUsed,
          },
        }
      : {}),
  };

  return redactSnapshot({
    capturedAt: new Date().toISOString(),
    host: hostInfo,
    manager: {
      agentId: managerState?.agentId ?? null,
      workspaceId: managerState?.workspaceId ?? null,
      pinned: managerState?.pinned ?? true,
      provider: managerState?.provider ?? null,
      model: managerState?.model ?? null,
      memoryBackend: deps.store.memory.id,
      ...(memoryLimit > 0 ? { memoryCount: memData.totalCount } : {}),
    },
    summary: {
      projectCount: projects.length,
      workspaceCount: workspaces.length,
      agentCount: agents.length,
      subagentCount: agents.filter(extractParentAgentId).length,
      runningAgentCount: agents.filter((a) => a.status === "running").length,
      attentionAgentCount: agents.filter((a) => a.requiresAttention).length,
      inboxCount: inboxState.summary.total,
      unreadCount: inboxState.summary.unreadCount,
      workingCount: inboxState.summary.workingCount,
      waitingCount: inboxState.summary.waitingCount,
      pendingPermissionCount: inboxState.summary.pendingPermissionCount,
      pendingQuestionCount: inboxState.summary.pendingQuestionCount,
      ...(includeTerminals ? { terminalCount: terminals.length } : {}),
      ...(includeSchedules ? { scheduleCount: schedules.length } : {}),
      providerCount: providers.length,
      pluginCount: plugins.length,
      enabledPluginCount: plugins.filter((p) => p.enabled).length,
      ...(includeSortie ? { sortieSessionCount: sortieData.value?.sessions.length ?? 0 } : {}),
      ...(hiveSection ? {
        hiveRunCount: hiveSection.summary.totalRuns ?? 0,
        hiveActiveRunCount: hiveSection.summary.activeRuns ?? 0,
        hiveAwaitingApprovalCount: hiveSection.summary.awaitingApprovalCount ?? 0,
        hiveActiveCallCount: hiveSection.summary.activeCallCount,
      } : {}),
    },
    inbox: { summary: inboxState.summary },
    ...(hiveSection ? {
      hive: {
        uiConnected: hiveSection.uiConnected,
        enabled: hiveSection.enabled,
        elsewhere: hiveSection.elsewhere,
        screen: hiveSection.screen,
        activeRunId: hiveSection.activeRunId,
        selectedTaskId: hiveSection.selectedTaskId,
        summary: hiveSection.summary,
        runs: hiveSection.runs.slice(0, 8).map((run) => ({
          id: run.id,
          title: run.title.slice(0, 120),
          status: run.status,
          workspaceId: run.workspaceId,
          workspaceName: run.workspaceName?.slice(0, 120) ?? null,
        })),
        fallbackAgents: hiveSection.fallbackAgents.slice(0, 8).map((agent) => ({
          agentId: agent.agentId,
          title: agent.title?.slice(0, 120) ?? null,
          status: agent.status,
        })),
      },
    } : {}),
    uiState: uiState ? {
      ...uiSummary,
      openTabs: uiSummary.openTabs?.slice(0, 16),
      tabGroupCount: tabGroups?.length,
    } : null,
    ...(includeTerminals ? { terminals } : {}),
    ...(includeSchedules ? { schedules } : {}),
    plugins: { pluginsEnabled: daemonConfig?.pluginsEnabled ?? true },
    ...(includeSortie ? { sortie: sortieData.value } : {}),
    ...(memoryLimit > 0 ? { memories: memData.entries.slice(0, memoryLimit) } : {}),
    ...(Object.keys(errors).length > 0 ? { partialErrors: errors } : {}),
  });
}

export function redactSnapshot<T>(value: T): T {
  return JSON.parse(JSON.stringify(value, (key, item) => {
    if (/(password|secret|api[_-]?key|token|authorization|privateKey|daemonUrl)$/i.test(key))
      return undefined;
    if (typeof item !== "string") return item;
    return item
      .replace(/([a-z]+:\/\/)[^/\s]*@/gi, "$1")
      .replace(/-----BEGIN [^-]*PRIVATE KEY-----[\s\S]*?(?:-----END [^-]*PRIVATE KEY-----|$)/g, "[redacted]")
      .replace(/\bBearer\s+[^\s,]+/gi, "[redacted]")
      .replace(/(password|token|secret|api[_-]?key)\s*[:=]\s*[^&\s,]+/gi, "$1=[redacted]");
  }));
}
