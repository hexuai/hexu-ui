// Draws the client code of a Paseo plugin as hexu-ui sees it, as text and without a window.
// It bundles the plugin with hexu-ui's compiler script but does not run Porffor.
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

interface Node {
  kind: string;
  text?: string;
  label?: string;
  title?: string;
  tooltip?: string;
  name?: string;
  icon?: string;
  value?: string | boolean;
  placeholder?: string;
  actionId?: string;
  inputId?: string;
  closeId?: string;
  disabled?: boolean;
  active?: boolean;
  badge?: string;
  children?: Node[];
  options?: { label: string; actionId?: string }[];
}

interface Surface {
  id: string;
  title?: string;
  tree?: Node;
  popover?: Node;
  closeId?: string;
  asleep?: boolean;
  isSettings?: boolean;
}

interface Effect {
  kind: string;
  method?: string;
  call?: number;
  screenId?: string;
}

interface Output {
  screens: Surface[];
  badges: Surface[];
  chatFooters: Surface[];
  sidebarItems: Surface[];
  footerIcons: Surface[];
  composerItems: Surface[];
  commands: { id: string; title: string; context: string }[];
  themes: { id: string; name: string }[];
  attachmentSources: { id: string }[];
  subscriptions: { id: number; name: string }[];
  effects: Effect[];
  gen: number;
}

interface Step {
  press?: string;
  type?: string;
  into?: number;
  command?: string;
  args?: string;
  answer?: unknown;
  fail?: string;
  to?: string;
  event?: unknown;
  from?: string;
  open?: string;
  wait?: number;
  input?: Record<string, unknown>;
}

interface Bundle {
  __paseo_keep_prepare(input: string): void;
  __paseo_keep_render(): string;
  __paseo_keep_dirty(): number;
}

const USAGE = `Usage: bun preview.ts PLUGIN_DIR ['[STEP, ...]']

Prints what the plugin draws, then again after each step:
  {"press": "Save"}                      press what has this text, label or tooltip
  {"type": "Ada", "into": 0}             type into a text field, counted from 0
  {"command": "/name", "args": "text"}   run a slash command or a Command Center item by its ID
  {"answer": {...}, "to": "rpc.name"}    answer the oldest waiting request of that name
  {"fail": "message", "to": "rpc.name"}  let that request fail
  {"event": {...}, "from": "sub.name"}   send an event of the subscription of that name
  {"open": "screen-id"}                  open another screen
  {"wait": 1000}                         let timers of the plugin come due
  {"input": {"agents": {...}}}           replace parts of what hexu-ui tells the plugin

HEXU_UI_PLUGIN_COMPILER is build-porffor-plugin-so.mjs, if it is not found from the hexu-ui command or
the current folder. The plugin's code runs in this process: preview only code that you trust.`;

const ENTRIES = ["index.hexu.tsx", "index.hexu.ts", ...["tsx", "ts", "jsx", "js"].map((end) => `index.client.${end}`)];

/** The browser half of a DSH plugin, which its package.json names. */
function dshEntry(pluginDir: string): string | undefined {
  const file = path.join(pluginDir, "package.json");
  if (!existsSync(file)) return undefined;
  const { dsh, exports } = JSON.parse(readFileSync(file, "utf8"));
  const client = exports?.["./client"];
  const name = typeof client === "string" ? client : client?.default;
  return dsh?.client && typeof name === "string" ? path.resolve(pluginDir, name) : undefined;
}
/** As often as hexu-ui draws again when an answer changed the state. */
const ROUNDS = 3;

function compilerScript(): string {
  const explicit = process.env.HEXU_UI_PLUGIN_COMPILER;
  if (explicit && existsSync(explicit)) return explicit;
  const hexu_ui = Bun.which("hexu-ui");
  for (const start of [hexu_ui && realpathSync(hexu_ui), process.cwd()]) {
    for (let dir = start || "/"; dir !== path.dirname(dir); dir = path.dirname(dir)) {
      for (const folder of ["scripts", "plugin-runtime"]) {
        const script = path.join(dir, folder, "build-porffor-plugin-so.mjs");
        if (existsSync(script)) return script;
      }
    }
  }
  throw new Error("No plugin compiler found. Install hexu-server, or set HEXU_UI_PLUGIN_COMPILER.");
}

async function load(pluginDir: string): Promise<Bundle> {
  const entry = ENTRIES.map((name) => path.resolve(pluginDir, name)).find(existsSync) ?? dshEntry(pluginDir);
  if (!entry) throw new Error(`${pluginDir} has no index.hexu.tsx, no index.client.tsx and no DSH client`);
  const dir = mkdtempSync(path.join(tmpdir(), "hexu-ui-plugin-preview-"));
  try {
    const bundle = path.join(dir, "bundle.mjs");
    const built = spawnSync("node", [compilerScript(), entry, bundle], {
      env: { ...process.env, PORFFOR_BUNDLE_ONLY: "1" },
      encoding: "utf8",
    });
    if (built.error) throw built.error;
    // What follows is the stack of the compiler script.
    const report = built.stderr.split("node:child_process")[0].trim();
    if (built.status !== 0) throw new Error(`hexu-ui cannot compile this plugin\n${report}`);
    if (report.includes("[WARNING]")) console.error(report);
    await import(pathToFileURL(bundle).href);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  return globalThis as unknown as Bundle;
}

const input: Record<string, unknown> = {
  workspaceId: "ws",
  agentId: "agent",
  composerText: "",
  layout: { width: 1000, compact: false },
  host: { id: "local", label: "Local", status: "online" },
  hosts: [],
  workspaces: { ws: { id: "ws", name: "main", directory: "/repo", status: "running", projectId: "project" } },
  agents: {
    agent: { id: "agent", title: "Fix a bug", status: "running", provider: "claude", workspaceId: "ws", metadata: {} },
  },
  projects: [{ projectId: "project", projectDisplayName: "Repo", projectRootPath: "/repo" }],
  settings: {},
  settingsRevisions: {},
};
const waiting: Effect[] = [];
const trees = new Map<string, Node>();
let output: Output;

const settle = () => new Promise((resolve) => setTimeout(resolve, 5));

/** One run of the plugin, in the order of paseo_plugin_eval in the compiled library. */
async function run(plugin: Bundle, extra: Record<string, unknown> = {}): Promise<void> {
  plugin.__paseo_keep_prepare(JSON.stringify({ ...input, ...extra }));
  await settle();
  output = JSON.parse(plugin.__paseo_keep_render());
  await settle();
  for (let round = 0; round < ROUNDS && plugin.__paseo_keep_dirty(); round++) {
    output = JSON.parse(plugin.__paseo_keep_render());
    await settle();
  }
  for (const effect of output.effects) {
    console.log(`  -> ${JSON.stringify(effect)}`);
    if (effect.call !== undefined) waiting.push(effect);
    if (effect.kind === "openScreen") input.openScreen = effect.screenId;
  }
  for (const screen of output.screens) if (screen.tree) trees.set(screen.id, screen.tree);
}

function nodes(root: Node | undefined): Node[] {
  return root ? [root, ...(root.children ?? []).flatMap(nodes)] : [];
}

/** What the user can see and press now. Closed screens and undrawn kinds are left out. */
function visible(): Node[] {
  const { screens, chatFooters, composerItems, footerIcons } = output;
  const open = screens.find((s) => s.id === input.openScreen) ?? screens[0];
  const surfaces = [...(open ? [open] : []), ...composerItems, ...chatFooters, ...footerIcons];
  return surfaces.flatMap((s) => [...nodes(s.tree), ...nodes(s.popover)]);
}

function textOf(node: Node): string {
  return node.text ?? node.label ?? (node.children ?? []).map(textOf).join("");
}

function actionFor(label: string): string {
  for (const node of visible()) {
    const option = node.options?.find((o) => o.label === label);
    if (option?.actionId) return option.actionId;
    if (!node.actionId || node.disabled) continue;
    if (node.tooltip === label || textOf(node) === label) return node.actionId;
  }
  throw new Error(`Nothing to press is called "${label}"`);
}

async function apply(plugin: Bundle, step: Step): Promise<void> {
  const send = (event: Record<string, unknown>) => run(plugin, { event: { ...event, gen: output.gen } });
  if (step.press !== undefined) return send({ kind: "press", id: actionFor(step.press) });
  if (step.type !== undefined) {
    const field = visible().filter((n) => n.kind === "input")[step.into ?? 0];
    if (!field) throw new Error(`There is no text field ${step.into ?? 0}`);
    return send({ kind: "input", id: field.inputId, value: step.type });
  }
  if (step.command !== undefined) {
    if (!output.commands.some((c) => c.id === step.command)) throw new Error(`No command ${step.command}`);
    return send({ kind: "command", id: step.command, value: step.args ?? "" });
  }
  if (step.answer !== undefined || step.fail !== undefined) {
    const at = waiting.findIndex((e) => !step.to || e.method === step.to);
    if (at < 0) throw new Error(`No request ${step.to ?? ""} waits for an answer`);
    const [{ call }] = waiting.splice(at, 1);
    const answer = step.fail === undefined ? { call, output: step.answer } : { call, error: step.fail };
    return run(plugin, { answers: [answer] });
  }
  if (step.event !== undefined) {
    const heard = output.subscriptions.filter((s) => !step.from || s.name === step.from);
    if (heard.length === 0) throw new Error(`The plugin does not listen to ${step.from ?? "anything"}`);
    return run(plugin, { answers: heard.map((s) => ({ sub: s.id, kind: "event", event: step.event })) });
  }
  if (step.open !== undefined) input.openScreen = step.open;
  else if (step.wait !== undefined) await new Promise((resolve) => setTimeout(resolve, step.wait));
  else if (step.input) Object.assign(input, step.input);
  else throw new Error(`Unknown step ${JSON.stringify(step)}`);
  return run(plugin);
}

function outline(node: Node, depth: number): void {
  const words = [node.kind, node.icon ?? (node.kind === "icon" ? node.name : undefined)];
  for (const text of [node.title, node.text, node.label, node.value, node.placeholder && `(${node.placeholder})`]) {
    if (text !== undefined && text !== "") words.push(JSON.stringify(text));
  }
  if (node.options) words.push(`[${node.options.map((o) => o.label).join(" | ")}]`);
  if (node.badge) words.push(`badge ${JSON.stringify(node.badge)}`);
  if (node.active) words.push("active");
  if (node.actionId) words.push(node.disabled ? "disabled" : "pressable");
  if (node.tooltip) words.push(`tooltip ${JSON.stringify(node.tooltip)}`);
  console.log("  ".repeat(depth) + words.filter(Boolean).join(" "));
  for (const child of node.children ?? []) outline(child, depth + 1);
}

function show(): void {
  const surfaces = (heading: string, list: Surface[]) => {
    for (const surface of list) {
      const tree = surface.tree ?? trees.get(surface.id);
      const note = `${surface.isSettings ? " (settings)" : ""}${surface.asleep ? " (closed, last content)" : ""}`;
      console.log(`${heading} ${surface.id} ${JSON.stringify(surface.title ?? "")}${note}`);
      if (tree) outline(tree, 1);
      if (surface.popover) {
        console.log("  popover");
        outline(surface.popover, 2);
      }
    }
  };
  surfaces("screen", output.screens);
  surfaces("above the message box", [...output.composerItems, ...output.chatFooters]);
  surfaces("foot of the sidebar", output.footerIcons);
  if (output.sidebarItems.length > 0 && output.screens.length === 0) {
    console.log("NOT SHOWN: sidebar items, because the plugin has no screen");
  }
  for (const command of output.commands) console.log(`command ${command.id} ${JSON.stringify(command.title)}`);
  for (const theme of output.themes) console.log(`theme ${theme.id} ${JSON.stringify(theme.name)}`);
  if (output.badges.length > 0) console.log("NOT SHOWN: workspace row badges");
  if (output.attachmentSources.length > 0) console.log("NOT SHOWN: attachment sources");
  if (output.subscriptions.length > 0) console.log(`listens to: ${output.subscriptions.map((s) => s.name).join(", ")}`);
  if (waiting.length > 0) console.log(`waiting for: ${waiting.map((e) => e.method ?? e.kind).join(", ")}`);
}

const [pluginDir, stepsJson = "[]"] = process.argv.slice(2);
if (!pluginDir || pluginDir === "--help") {
  console.log(USAGE);
  process.exit(pluginDir ? 0 : 1);
}
try {
  const steps: Step[] = JSON.parse(stepsJson);
  if (!Array.isArray(steps)) throw new Error("The steps must be a JSON array");
  const plugin = await load(pluginDir);
  await run(plugin);
  input.openScreen ??= output!.screens.find((screen) => screen.id !== "error")?.id;
  show();
  for (const step of steps) {
    console.log(`\n== ${JSON.stringify(step)}`);
    await apply(plugin, step);
    show();
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exit(1);
}
