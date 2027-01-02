import { expect, test } from "bun:test";
import { tmpdir } from "node:os";
import { mkdtempSync, rmSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { UiBridge } from "./actions";
import { buildManagerAgentTools } from "./agent-tools";
import { SETTINGS_GUIDE_CATALOG } from "./settings-guide";
import { ManagerStore } from "./store";
import { builtinAction, layoutAction, pluginActions, subscriptionsAction, viewsAction } from "../shared/surface";

const uiDir = process.env.HEXU_UI_DIR ?? resolve(import.meta.dir, "../../../../hexu-ui");
const src = (file: string) => readFileSync(resolve(uiDir, "src", file + ".rs"), "utf8");
// hexu-ui decides there how Manager reaches each control, and its own tests require an entry for every control.
const coverage = JSON.parse(readFileSync(resolve(uiDir, "src/manager/surfaces.json"), "utf8")) as {
  reachable: Record<string, Record<string, string>>;
  USER_ONLY_SURFACES: Record<string, Record<string, string>>;
};
function members(file: string, type: string) {
  const body = src(file).split(new RegExp("(?:enum|struct) " + type + " \\{"))[1]!.split("\n}")[0]!;
  return [...body.matchAll(/^    (?:pub(?:\(\w+\))? )?(\w+)\s*[:({,]/gm)].map((m) => m[1]!);
}

test("every view and settings section has a Manager navigation route", () => {
  const views = src("manager").split("fn parse_active_view")[1]!.split("\n}")[0]!;
  const explorer = src("manager").split("fn parse_explorer_tab")[1]!.split("\n}")[0]!;
  for (const [body, input] of [[views, viewsAction.input.shape.view], [explorer, viewsAction.input.shape.tab]] as const) {
    for (const arm of body.split("\n").filter((line) => line.includes("=> Some("))) {
      // Desktop opens as pane content. The "cua" open_view alias selects the explorer instead.
      if (arm.includes("Some(ActiveView::Cua)")) {
        expect(layoutAction.input.safeParse({ action: "split_right", content: "cua" }).success).toBe(true);
        expect(src("manager/surface")).toContain('"cua" => Some(PaneContent::cua(');
        continue;
      }
      const aliases = [...arm.matchAll(/"([^"]+)"/g)].map((m) => m[1]!);
      expect(aliases.some((alias) => input.safeParse(alias).success), arm).toBe(true);
    }
  }
  expect(members("state/explorer", "ExplorerTab").sort()).toEqual(
    [...explorer.matchAll(/Some\(ExplorerTab::(\w+)\)/g)].map((m) => m[1]!).sort(),
  );
  expect(members("state", "ActiveView").sort()).toEqual([
    ...views.matchAll(/Some\(ActiveView::(\w+)\)/g),
  ].map((m) => m[1]!).concat("AotPlugin", "FilePreview").sort());
  expect(pluginActions.input.shape.action.options).toContain("open");
  // A page opens by its label or another name of it. The settings guide has an entry for every page that does not
  // stay with the user.
  const settings = src("ui/settings").split("impl SettingsSection {")[1]!.split("\n}")[0]!;
  const pages = new Map<string, string>();
  for (const [, page, label] of settings.matchAll(/Self::(\w+) => "([^"]+)",/g))
    pages.set(label!.toLowerCase().replace(/[^a-z0-9]+/g, "_"), page!);
  for (const [, names, page] of settings.matchAll(/^ +(".+") => Self::(\w+),$/gm))
    for (const name of names!.split(" | ")) pages.set(JSON.parse(name), page!);
  const guided = SETTINGS_GUIDE_CATALOG.flatMap((entry) => entry.settingsSection ? [pages.get(entry.settingsSection)] : []);
  const userOnly = Object.keys(coverage.USER_ONLY_SURFACES["ui/settings::SettingsSection"] ?? {});
  expect([...new Set([...guided, ...userOnly])].sort()).toEqual(members("ui/settings", "SettingsSection").sort());
});

test("every control of hexu-ui names a real Manager action or a reason to stay with the user", () => {
  const available = new Set<string>();
  const dir = mkdtempSync(resolve(tmpdir(), "manager-controls-"));
  try {
    for (const tool of buildManagerAgentTools({
      host: { id: "test", label: "Test" }, store: new ManagerStore(dir), bridge: new UiBridge(),
    })) {
      available.add(tool.name);
      const shape = (tool.input as { shape?: Record<string, { options?: string[] } | undefined> }).shape;
      for (const action of (shape?.action ?? shape?.kind)?.options ?? []) available.add(tool.name + "." + action);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  for (const [domain, actions] of Object.entries({
    manager_builtin_action: "profiles create_profile update_profile delete_profile aliases create_alias update_alias delete_alias compress_aliases focus_sets create_focus_set update_focus_set delete_focus_set activate_focus_set cleanup_scan cleanup_targets cleanup_prune select_model",
    manager_views_action: "board_read board_pin board_unpin board_post board_reply board_delete",
    manager_subscriptions_action: "list usage routing switch enable disable next_agent clear_next_agent clear_cooldown refresh_usage",
    manager_plugin_actions: "list describe run health open settings enable disable reload compile remove theme updates",
  })) for (const action of actions.split(" ")) expect(available.has(domain + "." + action), action).toBe(true);
  const surfaces = new Set([...Object.keys(coverage.reachable), ...Object.keys(coverage.USER_ONLY_SURFACES)]);
  expect(surfaces.size).toBeGreaterThan(10);
  for (const surface of surfaces) {
    const routes = coverage.reachable[surface] ?? {};
    for (const route of Object.keys(routes)) expect(available.has(route), surface + " " + route).toBe(true);
    // The view test checks these. The manifest lists only the views and pages that open in another way or not at all.
    if (surface === "state::ActiveView" || surface === "ui/settings::SettingsSection") continue;
    const [file, type] = surface.split("::") as [string, string];
    expect([
      ...Object.values(routes).flatMap((names) => names.split(" ")), ...Object.keys(coverage.USER_ONLY_SURFACES[surface] ?? {}),
    ].sort(), surface).toEqual(members(file, type).sort());
  }
});

test("new native controls and their public action schemas stay in sync", () => {
  const handlers = src("manager/surface/builtin").split("#[cfg(test)]")[0]!;
  const plugins = src("manager/plugin_actions");
  const accounts = src("manager/surface").split("fn manager_accounts")[1]!.split("fn surface_call")[0]!;
  for (const [contract, rust] of [[builtinAction, handlers], [pluginActions, plugins], [subscriptionsAction, accounts]] as const)
    for (const action of contract.input.shape.action.options)
      expect(rust, action).toContain(JSON.stringify(action));
});
