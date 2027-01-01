import { afterEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import type { PaseoApi } from "./context";
import type { SpydrStateSnapshot } from "../shared/contracts";
import { UiBridge } from "./actions";
import { buildManagerAgentTools, buildManagerSystemPrompt } from "./agent-tools";
import { buildContextSnapshot } from "./context";
import { searchSettingsGuide } from "./settings-guide";
import {
  deriveTitleAndDescription,
  listSpydrAction,
  spydrActionHandler,
} from "./spydr";
import { ManagerStore } from "./store";

const tempDirs: string[] = [];

function makeTempDir(prefix = "paseo-manager-spydr-test-"): string {
  const dir = mkdtempSync(path.join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  while (tempDirs.length > 0) {
    rmSync(tempDirs.pop()!, { recursive: true, force: true });
  }
});

function createFakePaseo(overrides: {
  workspaces?: Array<Record<string, unknown>>;
  agents?: Array<Record<string, unknown>>;
} = {}): PaseoApi {
  const workspaces = overrides.workspaces ?? [
    {
      id: "ws-hexu",
      name: "hexu",
      projectDisplayName: "hexu",
      branch: "main",
      workspaceDirectory: "/repo/hexu",
    },
    {
      id: "ws-docs",
      name: "docs-site",
      projectDisplayName: "Docs",
      branch: "docs/spydr",
      workspaceDirectory: "/repo/docs-site",
    },
  ];
  const agents = overrides.agents ?? [];

  return {
    workspaces: {
      list: async () => ({ entries: workspaces, pageInfo: { hasMore: false } }),
    },
    projects: {
      list: async () => ({ entries: [] }),
    },
    agents: {
      list: async () => ({ entries: agents, pageInfo: { hasMore: false } }),
    },
    config: {
      get: async () => ({ config: { pluginsEnabled: true, plugins: {} } }),
    },
    providers: {
      listAvailable: async () => ({ providers: [{ provider: "codex", available: true }] }),
    },
    terminals: {
      list: async () => ({ terminals: [] }),
    },
    schedules: {
      list: async () => [],
    },
  } as unknown as PaseoApi;
}

function sampleSpydrSnapshot(overrides: Partial<SpydrStateSnapshot> = {}): SpydrStateSnapshot {
  return {
    enabled: true,
    elsewhere: false,
    screen: "run",
    activeRunId: 1,
    selectedTaskId: null,
    awaitingApprovalCount: 1,
    activeCallCount: 1,
    queuedCallCount: 0,
    totalRunCount: 3,
    totalTaskCount: 5,
    draft: {
      title: "",
      description: "",
      workspaceId: "ws-hexu",
      depth: null,
      forceSplit: false,
    },
    settings: {
      minSubtasks: 2,
      maxSubtasks: 4,
      maxDepth: 3,
      workers: 1,
      merge: "best",
      reviewRetries: 2,
      approveRoot: true,
      concurrency: 4,
      timeoutMinutes: 60,
      agentRetries: 2,
      maxTasks: 40,
      keepChats: false,
      model: { provider: "codex", model: null },
      roleModels: {},
    },
    runs: [
      {
        id: 1,
        title: "Refactor auth pipeline",
        description: "Split token verification and refresh paths.",
        workspaceId: "ws-hexu",
        workspaceName: null,
        cwd: "/repo/hexu",
        status: "working",
        paused: false,
        taskCount: 3,
        counts: { needsYou: 0, atWork: 1, failed: 0, waiting: 1, done: 1 },
        error: null,
        failedChat: null,
        hasResult: false,
        resultPreview: null,
        began: 1700000000,
        ended: null,
        activeCallCount: 1,
        queuedCallCount: 0,
        tasks: [
          {
            id: 1,
            parentId: null,
            title: "Refactor auth pipeline",
            status: "blocked",
            paused: false,
            childIds: [2, 3],
            error: null,
            failedChat: null,
            hasResult: false,
            resultPreview: null,
            rejects: 0,
            began: 1700000000,
            ended: null,
            activeCalls: [],
          },
          {
            id: 2,
            parentId: 1,
            title: "Token verification",
            status: "closed",
            paused: false,
            childIds: [],
            error: null,
            failedChat: null,
            hasResult: true,
            resultPreview: "Verified JWT signing.",
            rejects: 0,
            began: 1700000010,
            ended: 1700000060,
            activeCalls: [],
          },
          {
            id: 3,
            parentId: 1,
            title: "Refresh rotation",
            status: "working",
            paused: false,
            childIds: [],
            error: null,
            failedChat: null,
            hasResult: false,
            resultPreview: null,
            rejects: 0,
            began: 1700000020,
            ended: null,
            activeCalls: [
              {
                taskId: 3,
                role: "worker",
                seat: 0,
                agentId: "agent-spydr-worker-3",
                progress: "At work",
                queued: false,
                asksUser: false,
                since: 1700000020,
              },
            ],
          },
        ],
      },
      {
        id: 10,
        title: "Write release checklist",
        description: "Draft docs checklist.",
        workspaceId: "ws-docs",
        workspaceName: null,
        cwd: "/repo/docs-site",
        status: "awaiting_approval",
        paused: false,
        taskCount: 1,
        counts: { needsYou: 1, atWork: 0, failed: 0, waiting: 0, done: 0 },
        error: null,
        failedChat: null,
        hasResult: true,
        resultPreview: "Checklist ready.",
        began: 1700000100,
        ended: null,
        activeCallCount: 0,
        queuedCallCount: 0,
        tasks: [
          {
            id: 10,
            parentId: null,
            title: "Write release checklist",
            status: "awaiting_approval",
            paused: false,
            childIds: [],
            error: null,
            failedChat: null,
            hasResult: true,
            resultPreview: "Checklist ready.",
            rejects: 0,
            began: 1700000100,
            ended: null,
            activeCalls: [],
          },
        ],
      },
      {
        id: 20,
        title: "Fix flaky parser",
        description: "Resolve edge case in parser.",
        workspaceId: "ws-hexu",
        workspaceName: null,
        cwd: "/repo/hexu",
        status: "failed",
        paused: false,
        taskCount: 1,
        counts: { needsYou: 0, atWork: 0, failed: 1, waiting: 0, done: 0 },
        error: "Worker failed: timeout",
        failedChat: "agent-spydr-failed-20",
        hasResult: false,
        resultPreview: null,
        began: 1700000200,
        ended: 1700000300,
        activeCallCount: 0,
        queuedCallCount: 0,
        tasks: [
          {
            id: 20,
            parentId: null,
            title: "Fix flaky parser",
            status: "failed",
            paused: false,
            childIds: [],
            error: "Worker failed: timeout",
            failedChat: "agent-spydr-failed-20",
            hasResult: false,
            resultPreview: null,
            rejects: 0,
            began: 1700000200,
            ended: 1700000300,
            activeCalls: [],
          },
        ],
      },
    ],
    ...overrides,
  };
}

function seedBridge(spydr: SpydrStateSnapshot | null, selectedWorkspaceId: string | null = "ws-hexu"): UiBridge {
  const bridge = new UiBridge();
  bridge.updateUiState({
    activeView: "hive",
    selectedWorkspaceId,
    selectedAgentId: null,
    openTabs: [],
    splitPaneCount: 0,
    theme: "paseo-dark",
    density: "compact",
    terminalFont: "",
    explorerOpen: false,
    explorerTab: "files",
    sidebarOpen: true,
    focusMode: false,
    yoloMode: false,
    vibeMode: false,
    settingsLevel: "standard",
    managerPinned: true,
    managerName: "Manager",
    daemonUrl: "ws://127.0.0.1:6767",
    hive: spydr,
  });
  return bridge;
}

describe("paseo-manager Spydr awareness and control", () => {
  test("deriveTitleAndDescription handles explicit title and prompt-only inputs", () => {
    expect(
      deriveTitleAndDescription({
        prompt: "# Build release notes\nInclude benchmarks and migration steps.",
      }),
    ).toEqual({
      title: "Build release notes",
      description: "# Build release notes\nInclude benchmarks and migration steps.",
    });

    expect(
      deriveTitleAndDescription({
        title: "Custom Title",
        prompt: "Full prompt body",
      }),
    ).toEqual({
      title: "Custom Title",
      description: "Full prompt body",
    });
  });

  test("context snapshot includes Spydr runs, summary counts, and enriched workspace names", async () => {
    const dir = makeTempDir();
    const store = new ManagerStore(dir);
    const bridge = seedBridge(sampleSpydrSnapshot());
    const paseo = createFakePaseo();

    const snap = await buildContextSnapshot(
      {
        paseo,
        host: { id: "local", label: "Local" } as never,
        store,
        bridge,
      },
      { includeSortie: false, includeSchedules: false, includeTerminals: false },
    );

    const summary = snap.summary as Record<string, number>;
    expect(summary.hiveRunCount).toBe(3);
    expect(summary.hiveActiveRunCount).toBe(1);
    expect(summary.hiveAwaitingApprovalCount).toBe(1);
    expect(summary.hiveActiveCallCount).toBe(1);

    const hive = snap.hive as { uiConnected: boolean; runs: Array<{ workspaceName: string | null }> };
    expect(hive.uiConnected).toBe(true);
    expect(hive.runs[0].workspaceName).toBe("hexu");
    expect(hive.runs[1].workspaceName).toBe("Docs / docs-site");
  });

  test("listSpydrAction surfaces fallback agents when UI snapshot is missing", async () => {
    const bridge = new UiBridge();
    const paseo = createFakePaseo({
      agents: [
        {
          id: "a-spy-1",
          title: "Hive worker: Token verification",
          workspaceId: "ws-hexu",
          status: "running",
          provider: "codex",
        },
      ],
    });

    const res = await listSpydrAction(paseo, bridge);
    expect(res.ok).toBe(true);
    expect(res.uiConnected).toBe(false);
    expect(res.fallbackAgents).toHaveLength(1);
    expect(res.fallbackAgents[0].agentId).toBe("a-spy-1");
  });

  test("listSpydrAction filters by status, fuzzy workspace, query, and detects workspace ambiguity", async () => {
    const bridge = seedBridge(sampleSpydrSnapshot());
    const paseo = createFakePaseo({
      workspaces: [
        { id: "ws-hexu", name: "hexu", projectDisplayName: "hexu", workspaceDirectory: "/repo/hexu" },
        { id: "ws-hexu-2", name: "hexu-ui", projectDisplayName: "hexu", workspaceDirectory: "/repo/tp2" },
        { id: "ws-docs", name: "docs-site", projectDisplayName: "Docs", workspaceDirectory: "/repo/docs" },
      ],
    });

    const awaiting = await listSpydrAction(paseo, bridge, { status: "awaiting_approval" });
    expect(awaiting.ok).toBe(true);
    expect(awaiting.runs.map((r) => r.id)).toEqual([10]);

    const bySubtask = await listSpydrAction(paseo, bridge, {
      query: "Refresh rotation",
      includeTasks: false,
    });
    expect(bySubtask.ok).toBe(true);
    expect(bySubtask.runs.map((r) => r.id)).toEqual([1]);
    expect(bySubtask.runs[0].tasks).toEqual([]);

    const ambig = await listSpydrAction(paseo, bridge, { workspace: "hexu-" });
    expect(ambig.ok).toBe(true);
    expect(ambig.workspace?.id).toBe("ws-hexu-2");

    const multi = await listSpydrAction(paseo, bridge, { workspace: "hex" });
    expect(multi.ok).toBe(false);
    expect(multi.ambiguousWorkspaces).toHaveLength(2);
  });

  test("spydrActionHandler open_hive and start_run resolve fuzzy workspace, support dryRun, and dispatch payloads", async () => {
    const bridge = seedBridge(sampleSpydrSnapshot());
    const paseo = createFakePaseo();

    const opened = await spydrActionHandler(paseo, bridge, {
      action: "open_hive",
      workspace: "docs",
    });
    expect(opened.ok).toBe(true);
    expect(opened.dispatchedToUi).toBe(true);
    expect(opened.workspace?.id).toBe("ws-docs");

    const dry = await spydrActionHandler(paseo, bridge, {
      action: "start_run",
      workspace: "hexu",
      prompt: "Compare two caching approaches\nEvaluate memory and latency.",
      workers: 2,
      merge: "reconcile",
      preset: "auto_mix",
      depth: 2,
      forceSplit: true,
      dryRun: true,
    });
    expect(dry.ok).toBe(true);
    expect(dry.dryRun).toBe(true);
    expect(dry.dispatchedToUi).toBe(false);
    expect(dry.preview?.title).toBe("Compare two caching approaches");
    expect(dry.preview?.workspaceId).toBe("ws-hexu");

    const live = await spydrActionHandler(paseo, bridge, {
      action: "start_run",
      confirm: true,
      workspace: "hexu",
      prompt: "Compare two caching approaches\nEvaluate memory and latency.",
      workers: 2,
      merge: "reconcile",
      preset: "auto_mix",
      depth: 2,
      forceSplit: true,
    });
    expect(live.ok).toBe(true);
    expect(live.dispatchedToUi).toBe(true);

    const actions = bridge.pollActions();
    expect(actions).toHaveLength(2);
    expect(actions[0].kind).toBe("hive_action");
    expect(actions[0].payload).toEqual({ action: "open_hive", workspaceId: "ws-docs" });
    expect(actions[1].kind).toBe("hive_action");
    expect(actions[1].payload).toMatchObject({
      action: "start_run",
      title: "Compare two caching approaches",
      workspaceId: "ws-hexu",
      cwd: "/repo/hexu",
      depth: 2,
      forceSplit: true,
      preset: "auto_mix",
      settings: { workers: 2, merge: "reconcile" },
    });
  });

  test("spydrActionHandler enforces lifecycle guards, confirmation, ambiguity, and disabled/elsewhere checks", async () => {
    const bridge = seedBridge(sampleSpydrSnapshot());
    const paseo = createFakePaseo();

    const unconfirmed = await spydrActionHandler(paseo, bridge, { action: "start_run", prompt: "Review" });
    expect(unconfirmed.ok).toBe(false);
    const missingPrompt = await spydrActionHandler(paseo, bridge, { action: "start_run", confirm: true });
    expect(missingPrompt.ok).toBe(false);
    const missingWorkspace = await spydrActionHandler(paseo, bridge, {
      action: "start_run",
      prompt: "Review",
      confirm: true,
    });
    expect(missingWorkspace.ok).toBe(false);
    expect(missingWorkspace.message).toContain("Specify a workspace");

    const preview = await spydrActionHandler(paseo, bridge, {
      action: "approve_run",
      dryRun: true,
      confirm: true,
    });
    expect(preview.dispatchedToUi).toBe(false);
    expect(bridge.pendingCount()).toBe(0);

    // Approve auto-resolves the sole awaiting_approval run (#10).
    const approved = await spydrActionHandler(paseo, bridge, { action: "approve_run", confirm: true });
    expect(approved.ok).toBe(true);
    expect(approved.run?.id).toBe(10);

    // Approve on a non-awaiting run (#1) is refused.
    const badApprove = await spydrActionHandler(paseo, bridge, {
      action: "approve_run",
      confirm: true,
      runId: 1,
    });
    expect(badApprove.ok).toBe(false);

    // Reject includes feedback notes.
    const rejected = await spydrActionHandler(paseo, bridge, {
      action: "reject_run",
      confirm: true,
      runId: 10,
      notes: "Add rollback instructions.",
    });
    expect(rejected.ok).toBe(true);

    // Stop supports dryRun and live dispatch.
    const stopDry = await spydrActionHandler(paseo, bridge, {
      action: "stop_run",
      dryRun: true,
    });
    expect(stopDry.ok).toBe(true);
    expect(stopDry.dryRun).toBe(true);
    expect(stopDry.run?.id).toBe(1);

    // Delete requires explicit target and confirm: true.
    const delNoTarget = await spydrActionHandler(paseo, bridge, { action: "delete_run" });
    expect(delNoTarget.ok).toBe(false);

    const delUnconfirmed = await spydrActionHandler(paseo, bridge, {
      action: "delete_run",
      runId: 20,
    });
    expect(delUnconfirmed.ok).toBe(false);
    expect(delUnconfirmed.requiresConfirmation).toBe(true);

    const delConfirmed = await spydrActionHandler(paseo, bridge, {
      action: "delete_run",
      runId: 20,
      confirm: true,
    });
    expect(delConfirmed.ok).toBe(true);
    expect(delConfirmed.dispatchedToUi).toBe(true);

    // open_agent resolves active worker on run #1 and failedChat on run #20.
    const openWorker = await spydrActionHandler(paseo, bridge, {
      action: "open_agent",
      runId: 1,
      role: "worker",
      openBeside: true,
    });
    expect(openWorker.ok).toBe(true);
    const openFailed = await spydrActionHandler(paseo, bridge, {
      action: "open_agent",
      runId: 20,
    });
    expect(openFailed.ok).toBe(true);

    const queued = bridge.pollActions();
    expect(queued.at(-2)?.payload).toMatchObject({
      action: "open_agent",
      agentId: "agent-spydr-worker-3",
      openBeside: true,
    });
    expect(queued.at(-1)?.payload).toMatchObject({
      action: "open_agent",
      agentId: "agent-spydr-failed-20",
    });

    // Disabled Spydr blocks non-settings actions.
    const disabledBridge = seedBridge(sampleSpydrSnapshot({ enabled: false }));
    const blocked = await spydrActionHandler(paseo, disabledBridge, {
      action: "open_hive",
    });
    expect(blocked.ok).toBe(false);

    // Elsewhere lock blocks mutating actions while allowing open_hive.
    const lockedBridge = seedBridge(sampleSpydrSnapshot({ elsewhere: true }));
    const lockedStart = await spydrActionHandler(paseo, lockedBridge, {
      action: "start_run",
      prompt: "Test lock",
    });
    expect(lockedStart.ok).toBe(false);
    const lockedOpen = await spydrActionHandler(paseo, lockedBridge, {
      action: "open_hive",
    });
    expect(lockedOpen.ok).toBe(true);
  });

  test("focus_task, update_settings, apply_preset, set_view_mode, tools, prompt, and settings guide work", async () => {
    const dir = makeTempDir();
    const store = new ManagerStore(dir);
    const bridge = seedBridge(sampleSpydrSnapshot());
    const paseo = createFakePaseo();

    const focusedTask = await spydrActionHandler(paseo, bridge, {
      action: "focus_task",
      query: "Token verification",
    });
    expect(focusedTask.ok).toBe(true);
    expect(focusedTask.task?.id).toBe(2);

    const preset = await spydrActionHandler(paseo, bridge, {
      action: "apply_preset",
      preset: "quality",
    });
    expect(preset.ok).toBe(true);

    const updated = await spydrActionHandler(paseo, bridge, {
      action: "update_settings",
      concurrency: 8,
      keepChats: true,
    });
    expect(updated.ok).toBe(true);

    const view = await spydrActionHandler(paseo, bridge, {
      action: "set_view_mode",
      mode: "tree",
      followAgents: true,
    });
    expect(view.ok).toBe(true);

    const tools = buildManagerAgentTools({
      host: { id: "local", label: "Local" } as never,
      store,
      bridge,
    });
    const names = tools.map((t) => t.name);
    expect(names).toContain("manager_hive_list");
    expect(names).toContain("manager_hive_action");

    const prompt = buildManagerSystemPrompt([], "Manager");
    expect(prompt).toContain("manager_hive_list");
    expect(prompt).toContain("manager_hive_action");

    const hiveGuide = searchSettingsGuide({ query: "hive" });
    expect(hiveGuide.entries.some((e) => e.id === "hive" && e.title.startsWith("Hive"))).toBe(true);

    const openedHive = await spydrActionHandler(paseo, bridge, {
      action: "open_hive",
      workspace: "docs",
    });
    expect(openedHive.ok).toBe(true);
    expect(openedHive.workspace?.id).toBe("ws-docs");

    const hiveMode = await spydrActionHandler(paseo, bridge, {
      action: "set_view_mode",
      mode: "hive",
    });
    expect(hiveMode.ok).toBe(true);

    const fallbackBridge = new UiBridge();
    const fallbackPaseo = createFakePaseo({
      agents: [
        {
          id: "agent-hive-1",
          title: "Hive worker: Build honeycomb",
          workspaceId: "ws-hexu",
          status: "running",
          provider: "claude",
        },
        {
          id: "agent-legacy-1",
          title: "Spydr worker: Legacy ignored",
          workspaceId: "ws-hexu",
          status: "running",
          provider: "claude",
        },
      ],
    });
    const fallbackRes = await listSpydrAction(fallbackPaseo, fallbackBridge);
    expect(fallbackRes.ok).toBe(true);
    expect(fallbackRes.fallbackAgents.map((a) => a.agentId)).toEqual(["agent-hive-1"]);
  });
});
