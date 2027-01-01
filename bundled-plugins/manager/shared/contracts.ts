import { scheduleInput } from "./surface";
export * from "./surface";
export * from "./plugin-summary";
import { defineRpc, defineSubscription } from "@getpaseo/plugin";
import { z } from "zod";

export const MANAGER_PLUGIN_ID = "manager";
export const DEFAULT_MANAGER_NAME = "Manager";
export const MAX_MANAGER_NAME_LENGTH = 40;

export const memoryCategorySchema = z.enum([
  "preference",
  "workflow",
  "sortie",
  "project",
  "setting",
  "note",
]);
export type MemoryCategory = z.infer<typeof memoryCategorySchema>;

export const memoryEntrySchema = z.object({
  key: z.string(),
  value: z.string(),
  category: memoryCategorySchema,
  tags: z.array(z.string()),
  source: z.string().optional(),
  createdAt: z.string(),
  updatedAt: z.string(),
});
export type MemoryEntry = z.infer<typeof memoryEntrySchema>;

export const memoryMatchSchema = z.object({
  entry: memoryEntrySchema,
  score: z.number(),
  selected: z.boolean(),
  openInTab: z.boolean(),
});
export type MemoryMatch = z.infer<typeof memoryMatchSchema>;

export const spydrRoleSchema = z.enum([
  "decomposer",
  "worker",
  "synthesizer",
  "reviewer",
  "aggregator",
]);
export type SpydrRole = z.infer<typeof spydrRoleSchema>;

export const spydrMergeSchema = z.enum(["best", "reconcile"]);
export type SpydrMerge = z.infer<typeof spydrMergeSchema>;

export const spydrPresetSchema = z.enum([
  "quality",
  "value",
  "auto_mix",
  "independent_review",
  "single_model",
]);
export type SpydrPreset = z.infer<typeof spydrPresetSchema>;

export const spydrModelChoiceSchema = z.object({
  provider: z.string().default(""),
  model: z.string().nullable().default(null),
});
export type SpydrModelChoice = z.infer<typeof spydrModelChoiceSchema>;

export const spydrRoleModelsSchema = z
  .object({
    decomposer: spydrModelChoiceSchema.nullable().optional(),
    worker: spydrModelChoiceSchema.nullable().optional(),
    synthesizer: spydrModelChoiceSchema.nullable().optional(),
    reviewer: spydrModelChoiceSchema.nullable().optional(),
    aggregator: spydrModelChoiceSchema.nullable().optional(),
  })
  .default({});
export type SpydrRoleModels = z.infer<typeof spydrRoleModelsSchema>;

export const spydrSettingsSchema = z.object({
  minSubtasks: z.number().int().min(2).max(32).default(2),
  maxSubtasks: z.number().int().min(2).max(32).default(4),
  maxDepth: z.number().int().min(0).max(20).nullable().default(3),
  workers: z.number().int().min(1).max(8).default(1),
  merge: spydrMergeSchema.default("best"),
  reviewRetries: z.number().int().min(0).max(20).default(2),
  approveRoot: z.boolean().default(true),
  concurrency: z.number().int().min(1).max(32).default(4),
  timeoutMinutes: z.number().int().min(1).max(1440).default(60),
  agentRetries: z.number().int().min(0).max(20).default(2),
  maxTasks: z.number().int().min(5).max(500).nullable().default(40),
  keepChats: z.boolean().default(false),
  model: spydrModelChoiceSchema.default({ provider: "", model: null }),
  roleModels: spydrRoleModelsSchema,
});
export type SpydrSettings = z.infer<typeof spydrSettingsSchema>;

export const spydrCallSummarySchema = z.object({
  taskId: z.number().int().min(1),
  role: spydrRoleSchema,
  seat: z.number().int().min(0).default(0),
  agentId: z.string(),
  progress: z.string().default(""),
  queued: z.boolean().default(false),
  asksUser: z.boolean().default(false),
  since: z.number().int().nullable().default(null),
});
export type SpydrCallSummary = z.infer<typeof spydrCallSummarySchema>;

export const spydrTaskSummarySchema = z.object({
  id: z.number().int().min(1),
  parentId: z.number().int().min(1).nullable().default(null),
  title: z.string(),
  status: z.string(),
  paused: z.boolean().default(false),
  childIds: z.array(z.number().int().min(1)).default([]),
  error: z.string().nullable().default(null),
  failedChat: z.string().nullable().default(null),
  hasResult: z.boolean().default(false),
  resultPreview: z.string().nullable().default(null),
  rejects: z.number().int().min(0).default(0),
  began: z.number().int().nullable().default(null),
  ended: z.number().int().nullable().default(null),
  activeCalls: z.array(spydrCallSummarySchema).default([]),
});
export type SpydrTaskSummary = z.infer<typeof spydrTaskSummarySchema>;

export const spydrRunCountsSchema = z.object({
  needsYou: z.number().int().min(0).default(0),
  atWork: z.number().int().min(0).default(0),
  failed: z.number().int().min(0).default(0),
  waiting: z.number().int().min(0).default(0),
  done: z.number().int().min(0).default(0),
});
export type SpydrRunCounts = z.infer<typeof spydrRunCountsSchema>;

export const spydrRunSummarySchema = z.object({
  id: z.number().int().min(1),
  title: z.string(),
  description: z.string().default(""),
  workspaceId: z.string().nullable().default(null),
  workspaceName: z.string().nullable().optional().default(null),
  cwd: z.string().nullable().default(null),
  status: z.string(),
  paused: z.boolean().default(false),
  taskCount: z.number().int().min(1).default(1),
  counts: spydrRunCountsSchema.default({
    needsYou: 0,
    atWork: 0,
    failed: 0,
    waiting: 0,
    done: 0,
  }),
  error: z.string().nullable().default(null),
  failedChat: z.string().nullable().default(null),
  hasResult: z.boolean().default(false),
  resultPreview: z.string().nullable().default(null),
  began: z.number().int().nullable().default(null),
  ended: z.number().int().nullable().default(null),
  activeCallCount: z.number().int().min(0).default(0),
  queuedCallCount: z.number().int().min(0).default(0),
  tasks: z.array(spydrTaskSummarySchema).default([]),
});
export type SpydrRunSummary = z.infer<typeof spydrRunSummarySchema>;

export const spydrDraftSchema = z.object({
  title: z.string().default(""),
  description: z.string().default(""),
  workspaceId: z.string().nullable().default(null),
  depth: z.union([z.number().int().min(0).max(20), z.literal("unlimited")]).nullable().default(null),
  forceSplit: z.boolean().default(false),
});
export type SpydrDraft = z.infer<typeof spydrDraftSchema>;

export const spydrStateSnapshotSchema = z.object({
  workspaceTabOpen: z.boolean().optional(),
  timelineOpen: z.boolean().optional(),
  enabled: z.boolean().default(true),
  elsewhere: z.boolean().default(false),
  screen: z.enum(["run", "new", "settings"]).default("run"),
  activeRunId: z.number().int().min(1).nullable().default(null),
  selectedTaskId: z.number().int().min(1).nullable().default(null),
  awaitingApprovalCount: z.number().int().min(0).default(0),
  activeCallCount: z.number().int().min(0).default(0),
  queuedCallCount: z.number().int().min(0).default(0),
  totalRunCount: z.number().int().min(0).default(0),
  totalTaskCount: z.number().int().min(0).default(0),
  draft: spydrDraftSchema.nullable().default(null),
  settings: spydrSettingsSchema.optional(),
  runs: z.array(spydrRunSummarySchema).default([]),
});
export type SpydrStateSnapshot = z.infer<typeof spydrStateSnapshotSchema>;

export const uiStateSnapshotSchema = z.object({
  activeView: z.string().default("conversation"),
  selectedWorkspaceId: z.string().nullable().default(null),
  selectedAgentId: z.string().nullable().default(null),
  openTabs: z.array(z.string()).default([]),
  splitPaneCount: z.number().int().min(0).default(0),
  theme: z.string().default("paseo-dark"),
  density: z.string().default("compact"),
  terminalFont: z.string().default(""),
  explorerOpen: z.boolean().default(false),
  explorerTab: z.string().default("files"),
  sidebarOpen: z.boolean().default(true),
  focusMode: z.boolean().default(false),
  yoloMode: z.boolean().default(false),
  vibeMode: z.boolean().default(false),
  settingsLevel: z.string().default("standard"),
  managerPinned: z.boolean().default(true),
  managerName: z.string().default(DEFAULT_MANAGER_NAME),
  daemonUrl: z.string().optional().transform(() => ""),
  zenMode: z.boolean().optional(),
  vibeMinimized: z.boolean().optional(),
  tabsOnLeft: z.boolean().optional(),
  tabGroups: z.array(z.object({
    id: z.string(), name: z.string(), collapsed: z.boolean(), members: z.array(z.string()),
  })).optional(),
  resources: z.object({
    view: z.string(), qosAvailable: z.boolean(), autoOptimize: z.boolean(),
  }).optional(),
  daemon: z.object({
    serverId: z.string(), hostname: z.string(), version: z.string(), local: z.boolean(),
    hexu: z.boolean(), hexuManaged: z.boolean().nullable(),
  }).optional(),
  installedPlugins: z.array(z.object({
    id: z.string(), name: z.string().nullable(), enabled: z.boolean(), status: z.string(),
  })).optional(),
  hive: spydrStateSnapshotSchema.nullable().optional().default(null),
  updatedAt: z.string().optional(),
});
export type UiStateSnapshot = z.infer<typeof uiStateSnapshotSchema>;

export const publicUiActionKindSchema = z.enum([
  "open_settings",
  "open_view",
  "open_command_center",
  "select_workspace",
  "select_agent",
  "open_explorer_tab",
  "ping_target",
  "pin_workspace",
  "rename_workspace",
  "archive_workspace",
  "open_new_workspace",
  "rename_agent",
  "detach_subagents",
  "archive_agents",
  "cancel_agents",
  "set_sidebar_section",
  "set_theme",
  "set_titlebar_style",
  "set_terminal_font_size",
  "set_terminal_font",
  "set_setting",
  "toggle_focus_mode",
  "toggle_zen_mode",
  "toggle_yolo_mode",
  "toggle_vibe_mode",
  "toggle_sidebar",
  "toggle_explorer",
  "toggle_tabs_position",
  "toggle_quick_terminal",
  "open_terminal_tab",
  "open_browser_url",
  "split_pane",
  "close_split",
  "swap_split_panes",
  "focus_split_pane",
  "equalize_splits",
  "close_tab",
  "reopen_tabs",
  "port_forward",
  "cua_action",
  "schedule_action",
  "inbox_action",
  "hive_action",
  "open_feature_tour",
  "open_setup_wizard",
  "set_plugin_enabled",
  "set_manager_pinned",
  "set_manager_name",
  "show_toast",
]);
export const uiActionKindSchema = z.enum([...publicUiActionKindSchema.options, "surface"]);
export type UiActionKind = z.infer<typeof uiActionKindSchema>;

export const uiActionSchema = z.object({
  id: z.string(),
  kind: uiActionKindSchema,
  payload: z.record(z.string(), z.unknown()).default({}),
  createdAt: z.string(),
});
export type UiAction = z.infer<typeof uiActionSchema>;

export const managerStatusSchema = z.object({
  name: z.string().default(DEFAULT_MANAGER_NAME),
  agentId: z.string().nullable(),
  workspaceId: z.string().nullable(),
  pinned: z.boolean(),
  provider: z.string().nullable(),
  model: z.string().nullable(),
  memoryCount: z.number().int().min(0),
  memoryRevision: z.number().int().min(0).default(0),
  memoryBackend: z.string().optional(),
  uiStateUpdatedAt: z.string().nullable(),
  pendingActionsCount: z.number().int().min(0),
});
export type ManagerStatus = z.infer<typeof managerStatusSchema>;

export const getStatus = defineRpc({
  name: "manager.status",
  input: z.object({}).default({}),
  output: managerStatusSchema,
});

export const ensureAgent = defineRpc({
  name: "manager.ensure_agent",
  input: z
    .object({
      provider: z.string().optional(),
      model: z.string().optional(),
      forceNew: z.boolean().optional(),
    })
    .prefault({}),
  output: z.object({
    name: z.string().default(DEFAULT_MANAGER_NAME),
    agentId: z.string(),
    workspaceId: z.string().nullable(),
    created: z.boolean(),
    provider: z.string(),
    model: z.string().nullable(),
    pinned: z.boolean(),
  }),
});

export const setPinned = defineRpc({
  name: "manager.set_pinned",
  input: z.object({
    pinned: z.boolean(),
  }),
  output: z.object({
    pinned: z.boolean(),
    agentId: z.string().nullable(),
  }),
});

export const setName = defineRpc({
  name: "manager.set_name",
  input: z.object({
    name: z.string().max(80),
  }),
  output: z.object({
    name: z.string(),
    agentId: z.string().nullable(),
    status: managerStatusSchema,
  }),
});

export const memoryRemember = defineRpc({
  name: "manager.memory.remember",
  input: z.object({
    key: z.string().min(1).max(160),
    value: z.string().min(1).max(4000),
    category: memoryCategorySchema.default("preference"),
    tags: z.array(z.string().min(1).max(60)).max(20).default([]),
    source: z.string().max(120).optional(),
  }),
  output: z.object({
    entry: memoryEntrySchema,
    totalCount: z.number().int().min(0),
    evictedKeys: z.array(z.string()),
  }),
});

export const memoryRecall = defineRpc({
  name: "manager.memory.recall",
  input: z
    .object({
      query: z.string().max(400).optional(),
      category: memoryCategorySchema.optional(),
      tags: z.array(z.string().max(60)).max(12).optional(),
      limit: z.number().int().min(1).max(50).default(10),
    })
    .prefault({}),
  output: z.object({
    matches: z.array(memoryMatchSchema),
    totalCount: z.number().int().min(0),
  }),
});

export const memoryList = defineRpc({
  name: "manager.memory.list",
  input: z
    .object({
      category: memoryCategorySchema.optional(),
      limit: z.number().int().min(1).max(200).default(50),
    })
    .prefault({}),
  output: z.object({
    entries: z.array(memoryEntrySchema),
    totalCount: z.number().int().min(0),
  }),
});

export const memoryForget = defineRpc({
  name: "manager.memory.forget",
  input: z.object({
    confirm: z.boolean().optional(),
    dryRun: z.boolean().optional(),
    key: z.string().min(1).max(160),
  }),
  output: z.object({
    requiresConfirmation: z.boolean().optional(),
    dryRun: z.boolean().optional(),
    removed: z.boolean(),
    key: z.string(),
    totalCount: z.number().int().min(0),
  }),
});

export const updateUiState = defineRpc({
  name: "manager.ui_state.update",
  input: uiStateSnapshotSchema,
  output: z.object({
    ok: z.boolean(),
    updatedAt: z.string(),
  }),
});

export const queueUiAction = defineRpc({
  name: "manager.ui.action",
  input: z.object({
    confirm: z.boolean().optional(),
    dryRun: z.boolean().optional(),
    kind: publicUiActionKindSchema,
    payload: z.record(z.string(), z.unknown()).default({}),
  }),
  output: z.object({
    requiresConfirmation: z.boolean().optional(),
    dryRun: z.boolean().optional(),
    queued: z.boolean(),
    deliveredToSubscribers: z.number().int().min(0),
    action: uiActionSchema,
  }),
});

export const pollUiActions = defineRpc({
  name: "manager.ui.actions.poll",
  input: z
    .object({
      afterId: z.string().optional(),
      ackIds: z.array(z.string()).optional(),
    })
    .prefault({}),
  output: z.object({
    actions: z.array(uiActionSchema),
    status: managerStatusSchema,
  }),
});

export const watchUiActions = defineSubscription({
  name: "manager.ui.actions.watch",
  input: z.object({ replies: z.boolean().optional() }).default({}),
  event: z.discriminatedUnion("type", [
    z.object({
      type: z.literal("status"),
      status: managerStatusSchema,
    }),
    z.object({
      type: z.literal("action"),
      action: uiActionSchema,
    }),
  ]),
});

export const compressSchedulePrompt = defineSubscription({
  name: "manager.schedule.compress",
  input: z.object({ prompt: z.string().trim().min(1) }),
  event: z.union([
    z.object({ prompt: z.string() }),
    z.object({ error: z.string() }),
  ]),
});

export const compressAliases = defineSubscription({
  name: "manager.aliases.compress",
  input: z.object({
    aliases: z
      .record(z.string().min(1), z.string())
      .refine((aliases) => Object.keys(aliases).length > 0, "No aliases to compress"),
  }),
  event: z.union([
    z.object({ aliases: z.record(z.string(), z.string()) }),
    z.object({ error: z.string() }),
  ]),
});

export const contextSnapshot = defineRpc({
  name: "manager.context.snapshot",
  input: z
    .object({
      includeSortie: z.boolean().default(true),
      includeSchedules: z.boolean().default(true),
      includeTerminals: z.boolean().default(true),
      includeProcesses: z.boolean().default(true),
      includeHive: z.boolean().default(true),
      memoryLimit: z.number().int().min(0).max(30).default(12),
    })
    .prefault({}),
  output: z.record(z.string(), z.unknown()),
});

export const settingsGuideEntrySchema = z.object({
  id: z.string(),
  title: z.string(),
  category: z.string(),
  settingsSection: z.string().nullable(),
  pingTarget: z.string().nullable().default(null),
  configPath: z.string().nullable(),
  configKey: z.string().nullable(),
  cli: z.string().nullable(),
  shortcut: z.string().nullable(),
  summary: z.string(),
  tags: z.array(z.string()),
});
export type SettingsGuideEntry = z.infer<typeof settingsGuideEntrySchema>;

export const settingsGuide = defineRpc({
  name: "manager.settings.guide",
  input: z
    .object({
      query: z.string().max(300).optional(),
      category: z.string().max(80).optional(),
      limit: z.number().int().min(1).max(60).default(15),
    })
    .prefault({}),
  output: z.object({
    entries: z.array(settingsGuideEntrySchema),
    totalCatalogSize: z.number().int().min(0),
  }),
});

export const setPluginEnabled = defineRpc({
  name: "manager.plugins.set_enabled",
  input: z.object({
    pluginId: z.string().min(1).max(120),
    enabled: z.boolean(),
    dryRun: z.boolean().optional(),
    confirm: z.boolean().default(false),
    navigateAndPing: z.boolean().default(false),
  }),
  output: z.object({
    ok: z.boolean(),
    pluginId: z.string(),
    enabled: z.boolean(),
    previousEnabled: z.boolean().nullable(),
    requiresConfirmation: z.boolean().default(false),
    message: z.string(),
  }),
});

export const agentSelectionSchema = z.object({
  selectedAgentId: z.string().nullable(),
  openTabs: z.array(z.string()),
});

export const agentSearchMatchSchema = z.object({
  agentId: z.string(),
  title: z.string().nullable(),
  workspaceId: z.string().nullable(),
  workspaceName: z.string().nullable(),
  provider: z.string(),
  model: z.string().nullable(),
  status: z.string(),
  cwd: z.string(),
  lastActivityAt: z.string().nullable(),
  score: z.number(),
});
export type AgentSearchMatch = z.infer<typeof agentSearchMatchSchema>;

export const agentsSearch = defineRpc({
  name: "manager.agents.search",
  input: z
    .object({
      query: z.string().max(300).default(""),
      workspaceId: z.string().optional(),
      provider: z.string().optional(),
      daysAgo: z.number().min(0).max(365).optional(),
      limit: z.number().int().min(1).max(30).default(10),
      openTopMatch: z.boolean().default(false),
      openBeside: z.boolean().default(false),
    })
    .prefault({}),
  output: z.object({
    matches: z.array(agentSearchMatchSchema),
    totalScanned: z.number().int().min(0),
    uiSelection: z.enum(["live", "cached", "unavailable"]),
    openedAgentId: z.string().nullable(),
  }),
});

export const sortieSessionSchema = z.object({
  id: z.string(),
  name: z.string(),
  machine: z.string(),
  machineError: z.string(),
  backend: z.string(),
  profile: z.string(),
  repo: z.string(),
  branch: z.string(),
  created: z.string(),
});
export type SortieSession = z.infer<typeof sortieSessionSchema>;

export const sortieSessions = defineRpc({
  name: "manager.sortie.sessions",
  input: z
    .object({
      workspaceId: z.string().optional(),
    })
    .prefault({}),
  output: z.object({
    available: z.boolean(),
    sessions: z.array(sortieSessionSchema),
    warning: z.string(),
    error: z.string().nullable(),
    updatedAt: z.string(),
  }),
});

export const sortieProfiles = defineRpc({
  name: "manager.sortie.profiles",
  input: z.object({}).default({}),
  output: z.object({
    available: z.boolean(),
    profiles: z.array(z.string()),
    error: z.string().nullable(),
  }),
});

export const sortieActionKindSchema = z.enum([
  "launch",
  "attach",
  "follow",
  "stop",
  "resume",
  "release",
]);
export type SortieActionKind = z.infer<typeof sortieActionKindSchema>;

export const sortieAction = defineRpc({
  name: "manager.sortie.action",
  input: z.object({
    action: sortieActionKindSchema,
    workspaceId: z.string().min(1),
    sessionId: z.string().default(""),
    profile: z.string().default("shell"),
    backend: z.enum(["grok", "runpod", "ssh", "provider"]).default("grok"),
    dryRun: z.boolean().optional(),
    confirm: z.boolean().default(false),
    confirmation: z.string().default(""),
  }),
  output: z.object({
    ok: z.boolean(),
    title: z.string(),
    command: z.string(),
    requiresConfirmation: z.boolean().default(false),
    message: z.string(),
  }),
});

export const workspaceCandidateSchema = z.object({
  id: z.string(),
  name: z.string(),
  projectDisplayName: z.string().nullable(),
  branch: z.string().nullable(),
  directory: z.string(),
  displayLabel: z.string(),
});
export type WorkspaceCandidate = z.infer<typeof workspaceCandidateSchema>;

export const agentTargetSummarySchema = z.object({
  agentId: z.string(),
  title: z.string().nullable(),
  workspaceId: z.string().nullable(),
  workspaceName: z.string().nullable(),
  parentAgentId: z.string().nullable(),
  status: z.string(),
  provider: z.string(),
});
export type AgentTargetSummary = z.infer<typeof agentTargetSummarySchema>;

export const agentActionFailureSchema = agentTargetSummarySchema.extend({
  error: z.string(),
});
export type AgentActionFailure = z.infer<typeof agentActionFailureSchema>;

export const agentActionSkipSchema = z.object({
  agentId: z.string(),
  title: z.string().nullable(),
  reason: z.string(),
});
export type AgentActionSkip = z.infer<typeof agentActionSkipSchema>;

export const bulkAgentOpResultSchema = z.object({
  ok: z.boolean(),
  action: z.enum(["detach", "archive", "cancel"]),
  dryRun: z.boolean(),
  workspace: workspaceCandidateSchema.nullable(),
  ambiguousWorkspaces: z.array(workspaceCandidateSchema).default([]),
  ambiguousAgents: z.array(agentTargetSummarySchema).default([]),
  targets: z.array(agentTargetSummarySchema),
  succeeded: z.array(agentTargetSummarySchema),
  failed: z.array(agentActionFailureSchema),
  skipped: z.array(agentActionSkipSchema),
  dispatchedToUi: z.boolean().default(false),
  message: z.string(),
});
export type BulkAgentOpResult = z.infer<typeof bulkAgentOpResultSchema>;

export const agentsDetach = defineRpc({
  name: "manager.agents.detach",
  input: z
    .object({
      agentId: z.string().optional(),
      agentIds: z.array(z.string().min(1)).max(200).optional(),
      query: z.string().max(300).optional(),
      workspace: z.string().max(300).optional(),
      workspaceId: z.string().optional(),
      parentAgentId: z.string().optional(),
      confirm: z.boolean().optional(),
      dryRun: z.boolean().default(false),
    })
    .prefault({}),
  output: bulkAgentOpResultSchema,
});

export const bulkAgentActionKindSchema = z.enum(["detach", "archive", "cancel"]);
export type BulkAgentActionKind = z.infer<typeof bulkAgentActionKindSchema>;

export const agentsBulkAction = defineRpc({
  name: "manager.agents.bulk_action",
  input: z.object({
    action: bulkAgentActionKindSchema,
    workspace: z.string().max(300).optional(),
    workspaceId: z.string().optional(),
    parentAgentId: z.string().optional(),
    agentId: z.string().optional(),
    agentIds: z.array(z.string().min(1)).max(200).optional(),
    query: z.string().max(300).optional(),
    onlySubagents: z.boolean().default(false),
    includeRunning: z.boolean().default(false),
    confirm: z.boolean().optional(),
    dryRun: z.boolean().default(false),
  }),
  output: bulkAgentOpResultSchema,
});

export const workspaceActionKindSchema = z.enum([
  "select",
  "pin",
  "unpin",
  "rename",
  "archive",
  "create",
  "create_agent",
]);
export type WorkspaceActionKind = z.infer<typeof workspaceActionKindSchema>;

export const workspaceAction = defineRpc({
  name: "manager.workspaces.action",
  input: z.object({
    action: workspaceActionKindSchema,
    workspace: z.string().max(300).optional(),
    workspaceId: z.string().optional(),
    name: z.string().max(160).optional(),
    projectId: z.string().optional(),
    directory: z.string().max(1000).optional(),
    provider: z.string().max(160).optional(),
    title: z.string().max(160).optional(),
    prompt: z.string().max(16000).optional(),
    confirm: z.boolean().default(false),
    force: z.boolean().default(false),
    dryRun: z.boolean().default(false),
  }),
  output: z.object({
    ok: z.boolean(),
    action: workspaceActionKindSchema,
    dryRun: z.boolean().default(false),
    requiresConfirmation: z.boolean().default(false),
    workspace: workspaceCandidateSchema.nullable(),
    ambiguousWorkspaces: z.array(workspaceCandidateSchema).default([]),
    createdAgentId: z.string().nullable().default(null),
    message: z.string(),
  }),
});

export const agentManageKindSchema = z.enum([
  "focus",
  "rename",
  "detach",
  "cancel",
  "archive",
]);
export type AgentManageKind = z.infer<typeof agentManageKindSchema>;

export const agentManage = defineRpc({
  name: "manager.agents.manage",
  input: z.object({
    action: agentManageKindSchema,
    agentId: z.string().optional(),
    query: z.string().max(300).optional(),
    workspace: z.string().max(300).optional(),
    workspaceId: z.string().optional(),
    title: z.string().max(160).optional(),
    openBeside: z.boolean().default(false),
    includeRunning: z.boolean().default(false),
    confirm: z.boolean().optional(),
    dryRun: z.boolean().default(false),
  }),
  output: z.object({
    ok: z.boolean(),
    action: agentManageKindSchema,
    dryRun: z.boolean().default(false),
    agent: agentTargetSummarySchema.nullable(),
    ambiguousWorkspaces: z.array(workspaceCandidateSchema).default([]),
    ambiguousAgents: z.array(agentTargetSummarySchema).default([]),
    message: z.string(),
  }),
});

export const scheduleActionKindSchema = scheduleInput.shape.action;
export type ScheduleActionKind = z.infer<typeof scheduleActionKindSchema>;

export const scheduleAction = defineRpc({
  name: "manager.schedules.action",
  input: scheduleInput,
  output: z.object({
    ok: z.boolean(),
    action: scheduleActionKindSchema,
    scheduleId: z.string().nullable(),
    scheduleName: z.string().nullable(),
    dryRun: z.boolean().optional(),
    schedules: z.array(z.record(z.string(), z.unknown())).optional(),
    target: z.record(z.string(), z.unknown()).optional(),
    requiresConfirmation: z.boolean().default(false),
    ambiguousSchedules: z
      .array(z.object({ id: z.string(), name: z.string(), status: z.string().nullable() }))
      .default([]),
    message: z.string(),
  }),
});

export const inboxReasonSchema = z.enum(["permission", "question", "errored", "finished"]);
export type InboxReason = z.infer<typeof inboxReasonSchema>;

export const inboxFilterReasonSchema = z.enum([
  "all",
  "finished",
  "permission",
  "question",
  "errored",
  "needs_input",
]);
export type InboxFilterReason = z.infer<typeof inboxFilterReasonSchema>;

export const inboxPermissionActionSchema = z.object({
  id: z.string(),
  label: z.string(),
  behavior: z.enum(["allow", "deny"]).optional(),
});

export const inboxPendingPermissionSchema = z.object({
  id: z.string(),
  kind: z.string(),
  name: z.string(),
  title: z.string().nullable(),
  description: z.string().nullable(),
  actions: z.array(inboxPermissionActionSchema).default([]),
});
export type InboxPendingPermission = z.infer<typeof inboxPendingPermissionSchema>;

export const inboxItemSchema = z.object({
  agentId: z.string(),
  title: z.string().nullable(),
  workspaceId: z.string().nullable(),
  workspaceName: z.string().nullable(),
  parentAgentId: z.string().nullable(),
  isSubagent: z.boolean(),
  reason: inboxReasonSchema,
  priority: z.number().int().min(0),
  status: z.string(),
  provider: z.string(),
  requiresAttention: z.boolean(),
  attentionReason: z.string().nullable(),
  attentionTimestamp: z.string().nullable(),
  lastActivityAt: z.string().nullable(),
  lastError: z.string().nullable(),
  pendingPermissions: z.array(inboxPendingPermissionSchema).default([]),
});
export type InboxItem = z.infer<typeof inboxItemSchema>;

export const inboxSummarySchema = z.object({
  total: z.number().int().min(0),
  unreadCount: z.number().int().min(0),
  permissionCount: z.number().int().min(0),
  questionCount: z.number().int().min(0),
  erroredCount: z.number().int().min(0),
  finishedCount: z.number().int().min(0),
  workingCount: z.number().int().min(0),
  waitingCount: z.number().int().min(0),
  pendingPermissionCount: z.number().int().min(0),
  pendingQuestionCount: z.number().int().min(0),
});
export type InboxSummary = z.infer<typeof inboxSummarySchema>;

export const inboxList = defineRpc({
  name: "manager.inbox.list",
  input: z
    .object({
      reason: inboxFilterReasonSchema.default("all"),
      workspace: z.string().max(300).optional(),
      workspaceId: z.string().optional(),
      includeSubagents: z.boolean().default(true),
      limit: z.number().int().min(1).max(200).default(50),
    })
    .prefault({}),
  output: z.object({
    ok: z.boolean(),
    workspace: workspaceCandidateSchema.nullable(),
    ambiguousWorkspaces: z.array(workspaceCandidateSchema).default([]),
    summary: inboxSummarySchema,
    items: z.array(inboxItemSchema),
    working: z.array(agentTargetSummarySchema),
    waiting: z.array(agentTargetSummarySchema),
    message: z.string(),
  }),
});

export const inboxActionKindSchema = z.enum([
  "open_inbox",
  "expand_inbox",
  "collapse_inbox",
  "expand_working",
  "collapse_working",
  "next_attention",
  "open_item",
  "mark_read",
  "archive_finished",
  "respond_permission",
  "answer_question",
]);
export type InboxActionKind = z.infer<typeof inboxActionKindSchema>;

export const inboxAction = defineRpc({
  name: "manager.inbox.action",
  input: z.object({
    action: inboxActionKindSchema,
    agentId: z.string().optional(),
    agentIds: z.array(z.string().min(1)).max(200).optional(),
    query: z.string().max(300).optional(),
    workspace: z.string().max(300).optional(),
    workspaceId: z.string().optional(),
    reason: inboxFilterReasonSchema.optional(),
    all: z.boolean().default(false),
    openBeside: z.boolean().default(false),
    includeRunning: z.boolean().default(false),
    confirm: z.boolean().optional(),
    dryRun: z.boolean().default(false),
    requestId: z.string().optional(),
    behavior: z.enum(["allow", "deny"]).optional(),
    selectedActionId: z.string().optional(),
    updatedInput: z.record(z.string(), z.unknown()).optional(),
    answerText: z.string().max(4000).optional(),
    message: z.string().max(1000).optional(),
    interrupt: z.boolean().optional(),
  }),
  output: z.object({
    ok: z.boolean(),
    action: inboxActionKindSchema,
    dryRun: z.boolean().default(false),
    workspace: workspaceCandidateSchema.nullable(),
    ambiguousWorkspaces: z.array(workspaceCandidateSchema).default([]),
    ambiguousItems: z.array(inboxItemSchema).default([]),
    ambiguousPermissions: z.array(inboxPendingPermissionSchema).default([]),
    openedItem: inboxItemSchema.nullable().default(null),
    targets: z.array(inboxItemSchema).default([]),
    succeeded: z.array(inboxItemSchema).default([]),
    failed: z
      .array(inboxItemSchema.extend({ error: z.string() }))
      .default([]),
    skipped: z.array(agentActionSkipSchema).default([]),
    summary: inboxSummarySchema.nullable().default(null),
    dispatchedToUi: z.boolean().default(false),
    message: z.string(),
  }),
});

export const spydrStatusFilterSchema = z.enum([
  "all",
  "active",
  "awaiting_approval",
  "paused",
  "failed",
  "closed",
]);
export type SpydrStatusFilter = z.infer<typeof spydrStatusFilterSchema>;

export const spydrSummarySchema = z.object({
  totalRuns: z.number().int().min(0),
  activeRuns: z.number().int().min(0),
  awaitingApprovalCount: z.number().int().min(0),
  pausedRuns: z.number().int().min(0),
  failedRuns: z.number().int().min(0),
  closedRuns: z.number().int().min(0),
  activeCallCount: z.number().int().min(0),
  queuedCallCount: z.number().int().min(0),
  totalTasks: z.number().int().min(0),
});
export type SpydrSummary = z.infer<typeof spydrSummarySchema>;

export const spydrList = defineRpc({
  name: "manager.hive.list",
  input: z
    .object({
      status: spydrStatusFilterSchema.default("all"),
      workspace: z.string().max(300).optional(),
      workspaceId: z.string().optional(),
      query: z.string().max(300).optional(),
      includeTasks: z.boolean().default(true),
      limit: z.number().int().min(1).max(50).default(20),
    })
    .prefault({}),
  output: z.object({
    ok: z.boolean(),
    uiConnected: z.boolean(),
    enabled: z.boolean(),
    elsewhere: z.boolean(),
    screen: z.enum(["run", "new", "settings"]).nullable(),
    activeRunId: z.number().int().min(1).nullable(),
    selectedTaskId: z.number().int().min(1).nullable(),
    workspace: workspaceCandidateSchema.nullable(),
    ambiguousWorkspaces: z.array(workspaceCandidateSchema).default([]),
    summary: spydrSummarySchema,
    settings: spydrSettingsSchema.nullable(),
    draft: spydrDraftSchema.nullable(),
    runs: z.array(spydrRunSummarySchema),
    fallbackAgents: z.array(agentTargetSummarySchema).default([]),
    message: z.string(),
  }),
});

export const spydrActionKindSchema = z.enum([
  "open_hive",
  "new_run",
  "open_settings",
  "start_run",
  "focus_run",
  "focus_task",
  "pause_run",
  "resume_run",
  "stop_run",
  "retry_run",
  "approve_run",
  "reject_run",
  "delete_run",
  "clear_completed",
  "open_agent",
  "update_settings",
  "apply_preset",
  "set_view_mode",
]);
export type SpydrActionKind = z.infer<typeof spydrActionKindSchema>;

export const spydrDepthInputSchema = z.union([
  z.number().int().min(0).max(20),
  z.literal("unlimited"),
]);
export type SpydrDepthInput = z.infer<typeof spydrDepthInputSchema>;

export const spydrSettingsPatchSchema = z.object({
  minSubtasks: z.number().int().min(2).max(32).optional(),
  maxSubtasks: z.number().int().min(2).max(32).optional(),
  maxDepth: spydrDepthInputSchema.nullable().optional(),
  workers: z.number().int().min(1).max(8).optional(),
  merge: spydrMergeSchema.optional(),
  reviewRetries: z.number().int().min(0).max(20).optional(),
  approveRoot: z.boolean().optional(),
  concurrency: z.number().int().min(1).max(32).optional(),
  timeoutMinutes: z.number().int().min(1).max(1440).optional(),
  agentRetries: z.number().int().min(0).max(20).optional(),
  maxTasks: z.number().int().min(5).max(500).nullable().optional(),
  keepChats: z.boolean().optional(),
  provider: z.string().max(120).optional(),
  model: z.string().max(200).nullable().optional(),
  roleModels: spydrRoleModelsSchema.optional(),
});
export type SpydrSettingsPatch = z.infer<typeof spydrSettingsPatchSchema>;

export const spydrAction = defineRpc({
  name: "manager.hive.action",
  input: z.object({
    action: spydrActionKindSchema,
    workspace: z.string().max(300).optional(),
    workspaceId: z.string().optional(),
    runId: z.number().int().min(1).optional(),
    taskId: z.number().int().min(1).optional(),
    query: z.string().max(300).optional(),
    title: z.string().max(200).optional(),
    description: z.string().max(8000).optional(),
    prompt: z.string().max(8000).optional(),
    depth: spydrDepthInputSchema.optional(),
    forceSplit: z.boolean().optional(),
    preset: spydrPresetSchema.optional(),
    provider: z.string().max(120).optional(),
    model: z.string().max(200).nullable().optional(),
    roleModels: spydrRoleModelsSchema.optional(),
    workers: z.number().int().min(1).max(8).optional(),
    merge: spydrMergeSchema.optional(),
    concurrency: z.number().int().min(1).max(32).optional(),
    minSubtasks: z.number().int().min(2).max(32).optional(),
    maxSubtasks: z.number().int().min(2).max(32).optional(),
    maxDepth: spydrDepthInputSchema.nullable().optional(),
    maxTasks: z.number().int().min(5).max(500).nullable().optional(),
    approveRoot: z.boolean().optional(),
    keepChats: z.boolean().optional(),
    reviewRetries: z.number().int().min(0).max(20).optional(),
    agentRetries: z.number().int().min(0).max(20).optional(),
    timeoutMinutes: z.number().int().min(1).max(1440).optional(),
    notes: z.string().max(4000).optional(),
    agentId: z.string().optional(),
    role: spydrRoleSchema.optional(),
    openBeside: z.boolean().default(false),
    mode: z.enum(["hive", "tree"]).optional(),
    followAgents: z.boolean().optional(),
    fitView: z.boolean().optional(),
    showActivity: z.boolean().optional(),
    confirm: z.boolean().default(false),
    dryRun: z.boolean().default(false),
  }),
  output: z.object({
    ok: z.boolean(),
    action: spydrActionKindSchema,
    dryRun: z.boolean().default(false),
    requiresConfirmation: z.boolean().default(false),
    workspace: workspaceCandidateSchema.nullable().default(null),
    ambiguousWorkspaces: z.array(workspaceCandidateSchema).default([]),
    run: spydrRunSummarySchema.nullable().default(null),
    task: spydrTaskSummarySchema.nullable().default(null),
    ambiguousRuns: z.array(spydrRunSummarySchema).default([]),
    ambiguousTasks: z.array(spydrTaskSummarySchema).default([]),
    preview: z.record(z.string(), z.unknown()).nullable().default(null),
    dispatchedToUi: z.boolean().default(false),
    message: z.string(),
  }),
});
