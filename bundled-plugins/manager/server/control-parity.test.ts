import { expect, test } from "bun:test";
import { tmpdir } from "node:os";
import { mkdtempSync, rmSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { UiBridge } from "./actions";
import { buildManagerAgentTools } from "./agent-tools";
import { ManagerStore } from "./store";
import { builtinAction, pluginActions, subscriptionsAction, viewsAction } from "../shared/surface";

const src = (file: string) => readFileSync(resolve(import.meta.dir, "../../../native/hexu-ui/src", file + ".rs"), "utf8");
function members(file: string, type: string) {
  const body = src(file).split(new RegExp("(?:enum|struct) " + type + " \\{"))[1]!.split("\n}")[0]!;
  return [...body.matchAll(/^    (?:pub(?:\(\w+\))? )?(\w+)\s*[:({,]/gm)].map((m) => m[1]!);
}

test("every view and settings section has a Manager navigation route", () => {
  const views = src("manager").split("fn parse_active_view")[1]!.split("\n}")[0]!;
  const explorer = src("manager").split("fn parse_explorer_tab")[1]!.split("\n}")[0]!;
  for (const [body, input] of [[views, viewsAction.input.shape.view], [explorer, viewsAction.input.shape.tab]] as const) {
    for (const arm of body.split("\n").filter((line) => line.includes("=> Some("))) {
      const aliases = [...arm.matchAll(/"([^"]+)"/g)].map((m) => m[1]!);
      expect(aliases.some((alias) => input.safeParse(alias).success), arm).toBe(true);
    }
  }
  expect(members("state/explorer", "ExplorerTab").sort()).toEqual(
    [...explorer.matchAll(/Some\(ExplorerTab::(\w+)\)/g)].map((m) => m[1]!).sort(),
  );
  const settings = src("ui/settings").split("fn open_section_by_name")[1]!.split("\n}")[0]!;
  expect(members("state", "ActiveView").sort()).toEqual([
    ...views.matchAll(/Some\(ActiveView::(\w+)\)/g),
  ].map((m) => m[1]!).concat("AotPlugin").sort());
  expect(pluginActions.input.shape.action.options).toContain("open");
  expect(members("ui/settings", "SettingsSection").sort()).toEqual(
    [...settings.matchAll(/=> SettingsSection::(\w+),/g)].map((m) => m[1]!).sort(),
  );
});

// Map transport and follow-up work to the user operation that starts it.
const commands = {
  "system.switch_host": "Reconnect",
  "builtin.discover_hosts": "LanDiscoveryRefresh",
  "views.refresh": "RefreshAll",
  "views.open_view": "Ask Presence BranchSuggestions",
  "builtin.test_alert": "SetAlerts ShowAlert DismissAlert",
  "builtin.toggle_clipboard_pause": "SetClipboardSync",
  "views.vibe": "PlayFor",
  "workspace.select": "SetActiveWorkspace",
  "views.timeline_open": "FetchTimeline ReadHistory SubscribeTimelines FetchUploadedImage",
  "views.command_palette": "ListArchivedAgents",
  "resource.refresh": "FetchHostResources",
  "builtin.subagents": "ListProviderSubagents",
  "builtin.open_subagent": "FetchProviderSubagentTimeline",
  "builtin.send_prompt": "SendMessage",
  "builtin.switch_provider": "SwitchProvider",
  "inbox.mark_read": "ClearAttention",
  "agent.cancel": "CancelAgent",
  "agent.archive": "Archive",
  "agent.detach": "DetachAgent",
  "builtin.clear_progress": "UpdateAgentMetadata",
  "workspace.pin": "SetWorkspacePin",
  "builtin.delete_agent": "DeleteAgent",
  "workspace.create_agent": "CreateAgent",
  "views.arena_launch": "ArenaCreate ArenaRead",
  "builtin.set_model": "SetModel",
  "builtin.set_mode": "SetMode",
  "builtin.set_thinking": "SetThinking",
  "builtin.apply_profile": "ApplyProfile",
  "builtin.set_option": "SetOption",
  "builtin.runtime": "FetchAgent ListProviderControls",
  "inbox.respond_permission": "RespondPermission",
  "views.open_file": "PrefetchFilesRoot ListFiles ReadFile PrefetchExplorer",
  "views.review_open": "FetchCheckoutStatus FetchDiff ReleaseDiff",
  "terminal.list": "ListTerminals WatchTerminals",
  "terminal.create": "CreateTerminal",
  "terminal.close": "CloseTerminal",
  "terminal.open": "ObserveTerminal ResizeTerminal ColorTerminal",
  "terminal.send": "SendTerminalInput",
  "system.plugins": "PluginList PluginCatalogGet",
  "plugin.enable": "PluginEnable",
  "plugin.disable": "PluginDisable",
  "plugin.reload": "PluginReload",
  "plugin.remove": "PluginRemove",
  "plugin.health": "PluginLogsGet",
  "plugin.run": "PluginRpc PluginReloadAgent PluginCall",
  "plugin.open": "PluginRpcSubscribe PluginRpcRelease",
  "views.board_read": "WatchBoard PrefetchBoard",
  "views.explorer": "WatchCua StreamCuaDesktop",
  "views.profiles": "WatchManager",
  "builtin.update_profile": "SetDaemonConfig",
  "builtin.speech_models": "ListLocalSpeechModels",
  "builtin.install_model": "DownloadLocalSpeechModel",
  "builtin.remove_model": "DeleteLocalSpeechModel",
  "builtin.reconcile_skills": "ReconcileAgentSkills",
  "schedule.list": "ListSchedules",
  "builtin.schedule_logs": "FetchScheduleLogs",
  "schedule.pause": "PauseSchedule",
  "schedule.resume": "ResumeSchedule",
  "schedule.run_once": "RunScheduleOnce",
  "schedule.delete": "DeleteSchedule",
  "schedule.update": "SaveSchedule",
  "workspace.create": "CreateWorkspace",
  "builtin.project_add": "AddProject",
  "builtin.project_create": "CreateProjectDirectory",
  "builtin.project_clone": "CloneGithubProject",
  "builtin.project_search": "SearchGithubRepos",
  "views.add_project": "DirectorySuggestions",
  "views.dictation_start": "DictationStreamStart DictationStreamChunk",
  "views.dictation_stop": "DictationStreamFinish DictationStreamCancel",
};
const requests = {
  "plugin.check_updates": "PluginRegistry CheckPluginUpdates",
  "plugin.update": "UpdatePlugin",
  "builtin.daybreak": "Daybreak",
  "builtin.agent_queue": "Queue",
  "builtin.withdraw_queued": "WithdrawQueued",
  "builtin.send_queued": "PromoteQueued",
  "views.command_palette": "Commands",
  "views.open_file": "Files",
  "views.find_in_chat": "FindInHistory SearchConversation",
  "workspace.archive": "InspectArchive ArchiveWorkspace",
  "builtin.undo_archive": "UndoArchive",
  "builtin.remove_project": "RemoveProject",
  "builtin.background_work": "BackgroundWork",
  "builtin.stop_work": "StopBackgroundWork",
  "agent.rename": "Rename",
  "builtin.import_list": "ImportableSessions",
  "builtin.import_sessions": "ImportSession",
  "resource.compact_database": "CompactDaemonDatabase",
  "hive.start_run": "SpydrWorktree",
  "views.bug_triage_start": "BugTriageAddProject BugTriageRenameProject BugTriageCreateWorkspace BugTriageRenameWorkspace",
};
const pluginControls = {
  "plugin.check_updates": "Browse CheckUpdates",
  "plugin.update": "Update",
  "plugin.update_all": "UpdateAll",
  "plugin.enable": "SetEnabled",
  "plugin.reload": "Reload",
  "plugin.remove": "Remove",
  "plugin.health": "FetchLogs",
  "plugin.list": "FetchCatalog",
  "plugin.compile": "CompileAot",
  "plugin.compile_all": "CompileAllAot",
  "plugin.open": "OpenAotScreen OpenPage",
  "views.explorer": "ConfigureComputerUse",
  "plugin.theme": "ApplyPluginTheme",
};
const local = {
  pairingCredentials: "LanPairingStart LanPairingSubmitPin LanPairingCancel AddRelayToRemote",
  clipboardAndNativeFileHandles: "ClipboardSyncPublish UploadFile ReadDroppedLocalImages PickFiles PickBoardAvatar",
  desktopInput: "CuaDesktopWire",
};
const settings = {
  "views.setup_wizard": "start_setup",
  "views.feature_tour": "start_tour",
  "plugin.theme": "plugin_theme_changed",
  "system.switch_host": "connect_host",
  "builtin.check_updates": "check_updates",
  "builtin.install_update": "install_hexu_ui_update",
  "microvm.install": "install_microvm view_microvm_terminal",
  "builtin.speech_models": "voice_action",
  "builtin.test_alert": "test_alert",
  "builtin.install_local_skills": "install_hexu_ui_skills",
  "builtin.reconcile_skills": "install_paseo_skills",
  "plugin.settings": "plugin_action",
  "views.bug_triage": "bug_report",
  "builtin.toggle_clipboard_pause": "clipboard_sync_toggle_pause",
  "settings.set": "config_changed theme_changed daemon_patch clipboard_sync_changed",
  "settings.name": "manager_name_changed",
  "views.open_view": "open_experimental",
};
const localSettings = {
  credentials: "reconnect pairing lan_action",
  liveProcess: "restart",
  clipboard: "clipboard_sync_push_now",
};

test("UI commands and settings controls require a live Manager action or a local boundary", () => {
  const available = new Set<string>();
  const dir = mkdtempSync(resolve(tmpdir(), "manager-controls-"));
  try {
    for (const tool of buildManagerAgentTools({
      host: { id: "test", label: "Test" }, store: new ManagerStore(dir), bridge: new UiBridge(),
    })) {
      if (tool.name === "manager_set_name") available.add("settings.name");
      if (tool.name === "manager_set_setting") available.add("settings.set");
      const name = tool.name.replace(/^manager_/, "").replace(/_(?:actions?|manage)$/, "");
      const shape = (tool.input as { shape?: { action?: { options?: string[] } } }).shape;
      for (const action of shape?.action?.options ?? []) available.add(name + "." + action);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  for (const route of [...Object.keys(commands), ...Object.keys(settings), ...Object.keys(requests), ...Object.keys(pluginControls)])
    expect(available.has(route), route).toBe(true);
  for (const [domain, actions] of Object.entries({
    builtin: "profiles create_profile update_profile delete_profile aliases create_alias update_alias delete_alias compress_aliases focus_sets create_focus_set update_focus_set delete_focus_set activate_focus_set cleanup_scan cleanup_targets cleanup_prune select_model",
    views: "board_read board_pin board_unpin board_post board_reply board_delete",
    subscriptions: "list usage routing switch enable disable next_agent clear_next_agent clear_cooldown refresh_usage",
    plugin: "list describe run health open settings enable disable reload compile remove theme updates",
  })) for (const action of actions.split(" ")) expect(available.has(domain + "." + action), action).toBe(true);
  const mapped = (...groups: Record<string, string>[]) => groups.flatMap((group) => Object.values(group).flatMap((names) => names.split(" "))).sort();
  // Repository installation has its own tool on builds with the source picker.
  const repo = available.has("system.install_plugin");
  expect(members("ask", "Ask").sort()).toEqual(mapped(requests, {
    installation: repo ? "InstallPlugin EnablePluginsForRepo" : "InstallPlugin",
    credentials: "PairingOffer NetworkTunnelTicket",
    managerBootstrap: "EnablePluginsForManager InstallManager",
  }));
  expect(members("ui/settings", "PluginAction").sort()).toEqual(mapped(pluginControls, {
    managerBootstrap: "InstallManager",
    installation: repo ? "Install EnableAndInstall" : "Install",
  }));
  expect(members("ui/voice_settings", "VoiceAction")).toEqual(["RefreshModels", "DownloadModel", "DeleteModel"]);
  expect(members("protocol", "AgentOptionControl")).toEqual(["Toggle", "Select", "Unknown"]);
  expect(members("ui/settings", "LanSettingsAction")).toEqual([
    "RefreshDiscovery", "StartPairing", "SubmitPin", "CancelPairing", "AddRelayToRemote",
  ]);
  expect(members("client/commands", "UiCommand").sort()).toEqual(mapped(commands, local));
  expect(members("ui/settings", "SettingsAction").sort()).toEqual(mapped(settings, localSettings));
});

test("new native controls and their public action schemas stay in sync", () => {
  const handlers = src("manager/surface/builtin").split("#[cfg(test)]")[0]!;
  const plugins = src("manager/plugin_actions");
  const accounts = src("manager/surface").split("fn manager_accounts")[1]!.split("fn surface_call")[0]!;
  for (const [contract, rust] of [[builtinAction, handlers], [pluginActions, plugins], [subscriptionsAction, accounts]] as const)
    for (const action of contract.input.shape.action.options)
      expect(rust, action).toContain(JSON.stringify(action));
});
