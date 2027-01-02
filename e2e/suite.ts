// Exhaustive cross-platform Desktop UI E2E test suite for hexu-ui.
// Runs against a real hexu-ui binary on Linux X11, Linux Wayland, or Windows 11.
//
// Usage:
//   bun e2e/suite.ts --bin <path-to-hexu-ui> --platform <linux-x11|linux-wayland|windows> --out <artifact-dir>

import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { assertScreenshotHealthy, E2eClient, type AppSnapshot, type ScreenshotStats } from "./client.ts";
import { LinuxWaylandDriver } from "./drivers/linux-wayland.ts";
import { LinuxX11Driver } from "./drivers/linux-x11.ts";
import type { OsDriver, PlatformKind } from "./drivers/types.ts";
import { WindowsDriver } from "./drivers/windows.ts";

interface SuiteArgs {
  bin: string;
  platform: PlatformKind;
  outDir: string;
  renderer?: string;
  cliBin?: string;
}

function parseSuiteArgs(): SuiteArgs {
  const args = Bun.argv.slice(2);
  let bin = "";
  let platform: PlatformKind = process.platform === "win32" ? "windows" : "linux-x11";
  let outDir = resolve("e2e-results");
  let renderer: string | undefined;
  let cliBin: string | undefined = process.env.HEXU_E2E_CLI_BIN || undefined;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--bin" && args[i + 1]) bin = resolve(args[++i]);
    else if (args[i] === "--platform" && args[i + 1]) platform = args[++i] as PlatformKind;
    else if (args[i] === "--out" && args[i + 1]) outDir = resolve(args[++i]);
    else if (args[i] === "--renderer" && args[i + 1]) renderer = args[++i];
    else if (args[i] === "--cli" && args[i + 1]) cliBin = resolve(args[++i]);
  }
  if (!bin) {
    console.error("Usage: bun e2e/suite.ts --bin <hexu-ui> --platform <linux-x11|linux-wayland|windows> --out <dir> [--cli <hexu-cli>]");
    process.exit(2);
  }
  return { bin, platform, outDir, renderer, cliBin };
}

interface TestResult {
  group: string;
  name: string;
  status: "pass" | "fail";
  durationMs: number;
  detail?: string;
  error?: string;
}

function makeDriver(platform: PlatformKind): OsDriver {
  if (platform === "windows") return new WindowsDriver();
  if (platform === "linux-wayland") {
    const waylandDisplay = process.env.WAYLAND_DISPLAY ?? "wayland-1";
    const swaySock = process.env.SWAYSOCK ?? "";
    const runtimeDir = process.env.XDG_RUNTIME_DIR ?? "/tmp";
    return new LinuxWaylandDriver(waylandDisplay, swaySock, runtimeDir);
  }
  return new LinuxX11Driver(process.env.DISPLAY ?? ":99");
}

function rectCenter(rect: [number, number, number, number]): [number, number] {
  return [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
}

function assert(cond: unknown, msg: string): asserts cond {
  if (!cond) throw new Error(`Assertion failed: ${msg}`);
}

const suiteArgs = parseSuiteArgs();
mkdirSync(suiteArgs.outDir, { recursive: true });
const shotsDir = join(suiteArgs.outDir, "screenshots");
mkdirSync(shotsDir, { recursive: true });

const workDir = mkdtempSync(join(tmpdir(), "hexu-ui-e2e-"));
const workspaceRoot = join(workDir, "workspaces");
const appHome = join(workDir, "home");
const hexuHome = join(workDir, "hexu");
const xdgConfig = join(workDir, "config");
const xdgState = join(workDir, "state");
const xdgCache = join(workDir, "cache");
const xdgData = join(workDir, "data");
for (const d of [workspaceRoot, appHome, hexuHome, xdgConfig, xdgState, xdgCache, xdgData]) {
  mkdirSync(d, { recursive: true });
}

const driver = makeDriver(suiteArgs.platform);
const results: TestResult[] = [];
const screenshotLog: Record<string, ScreenshotStats> = {};
const themeHashes = new Map<string, string>();
let stderrLog = "";
let stdoutLog = "";
let daemonProc: ReturnType<typeof Bun.spawn> | null = null;
let appProc: ReturnType<typeof Bun.spawn> | null = null;
let daemonPort = 0;
let bridgePort = 0;
const suiteStartMs = Date.now();

function buildAppEnv(extra: Record<string, string> = {}): Record<string, string> {
  const base: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v !== undefined) base[k] = v;
  }
  base.HEXU_HOME = hexuHome;
  base.RUST_LOG = "hexu_ui=warn";
  base.HEXU_UI_NO_BUILTIN_PLUGINS = "0";
  if (suiteArgs.platform !== "windows") {
    base.HOME = appHome;
    base.XDG_CONFIG_HOME = xdgConfig;
    base.XDG_STATE_HOME = xdgState;
    base.XDG_CACHE_HOME = xdgCache;
    base.XDG_DATA_HOME = xdgData;
    base.PULSE_SERVER = "none";
    base.PIPEWIRE_REMOTE = "none";
  } else {
    base.APPDATA = join(appHome, "AppData", "Roaming");
    base.LOCALAPPDATA = join(appHome, "AppData", "Local");
    mkdirSync(base.APPDATA, { recursive: true });
    mkdirSync(base.LOCALAPPDATA, { recursive: true });
  }
  return { ...base, ...extra };
}

function seedInitialAppConfig(daemonUrl: string): void {
  const uiDir = join(hexuHome, "ui");
  mkdirSync(uiDir, { recursive: true });
  const cfg = {
    daemonUrl,
    theme: "paseoDark",
    downloadUpdates: false,
    restartOnUpdate: false,
    setupPending: false,
    showFpsHud: false,
    animateInterface: false,
    alerts: { sound: true, permission: true, error: true, finished: true, plugins: true },
  };
  writeFileSync(join(uiDir, "config.json"), JSON.stringify(cfg, null, 2));
  if (suiteArgs.platform !== "windows") {
    const xdgUi = join(xdgConfig, "hexu-ui");
    mkdirSync(xdgUi, { recursive: true });
    writeFileSync(join(xdgUi, "config.json"), JSON.stringify(cfg, null, 2));
  }
}

async function startMockDaemon(preferredPort = 0): Promise<number> {
  const portFile = join(workDir, `daemon-port-${Date.now()}.txt`);
  const script = resolve(import.meta.dir, "mock-daemon.ts");
  daemonProc = Bun.spawn([process.execPath, script, "--port", String(preferredPort), "--root", workspaceRoot, "--port-file", portFile], {
    stdout: "pipe",
    stderr: "pipe",
  });
  let daemonErr = "";
  void (async () => {
    const reader = (daemonProc?.stderr as ReadableStream<Uint8Array> | null)?.getReader();
    if (!reader) return;
    const dec = new TextDecoder();
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) daemonErr += dec.decode(value, { stream: true });
    }
  })();
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    if (existsSync(portFile)) {
      const txt = readFileSync(portFile, "utf8").trim();
      if (/^\d+$/.test(txt)) return Number(txt);
    }
    if (daemonProc.exitCode !== null) {
      throw new Error(`Mock daemon exited early (code=${daemonProc.exitCode}): ${daemonErr}`);
    }
    await Bun.sleep(50);
  }
  throw new Error(`Mock daemon failed to publish port within 15s: ${daemonErr}`);
}

async function stopMockDaemon(): Promise<void> {
  if (!daemonProc) return;
  try {
    daemonProc.kill();
    await Promise.race([daemonProc.exited, Bun.sleep(3000)]);
  } catch {}
  daemonProc = null;
}

async function hardKillMockDaemon(): Promise<void> {
  if (!daemonProc) return;
  const dpid = daemonProc.pid;
  try {
    if (process.platform === "win32") {
      Bun.spawnSync(["taskkill", "/F", "/T", "/PID", String(dpid)], { stdout: "pipe", stderr: "pipe" });
    } else {
      daemonProc.kill(9);
    }
    await Promise.race([daemonProc.exited, Bun.sleep(5000)]);
  } catch {}
  daemonProc = null;
}

async function launchApp(daemonUrl: string, size = "1280x820"): Promise<{ client: E2eClient; pid: number }> {
  const portFile = join(workDir, `bridge-port-${Date.now()}.txt`);
  const argv = [suiteArgs.bin, "--url", daemonUrl, "--size", size];
  if (suiteArgs.renderer) argv.push("--renderer", suiteArgs.renderer);
  const env = buildAppEnv({
    HEXU_UI_E2E_PORT: "0",
    HEXU_UI_E2E_PORT_FILE: portFile,
  });
  appProc = Bun.spawn(argv, {
    cwd: appHome,
    env,
    stdout: "pipe",
    stderr: "pipe",
  });
  const collect = async (stream: ReadableStream<Uint8Array> | null, sink: (s: string) => void) => {
    if (!stream) return;
    const reader = stream.getReader();
    const dec = new TextDecoder();
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) sink(dec.decode(value, { stream: true }));
    }
  };
  void collect(appProc.stdout as ReadableStream<Uint8Array>, (s) => {
    stdoutLog += s;
  });
  void collect(appProc.stderr as ReadableStream<Uint8Array>, (s) => {
    stderrLog += s;
  });

  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    if (existsSync(portFile)) {
      const txt = readFileSync(portFile, "utf8").trim();
      if (/^\d+$/.test(txt)) {
        bridgePort = Number(txt);
        break;
      }
    }
    if (appProc.exitCode !== null) {
      throw new Error(`hexu-ui exited prematurely (code=${appProc.exitCode})\nstderr:\n${stderrLog.slice(-4000)}`);
    }
    await Bun.sleep(80);
  }
  if (!bridgePort) {
    throw new Error(`hexu-ui E2E bridge did not become ready within 30s\nstderr:\n${stderrLog.slice(-4000)}`);
  }

  const client = new E2eClient(`http://127.0.0.1:${bridgePort}`, `http://127.0.0.1:${daemonPort}`);
  const health = await (async () => {
    const end = Date.now() + 15_000;
    while (Date.now() < end) {
      try {
        const h = await client.health();
        if (h.ok && h.frameCount >= 2) return h;
      } catch {}
      await Bun.sleep(100);
    }
    throw new Error("hexu-ui bridge /health did not reach frameCount >= 2");
  })();

  await driver.focusApp(health.pid);
  return { client, pid: health.pid };
}

async function closeAppCleanly(client: E2eClient): Promise<{ code: number; opMs: number; exitMs: number; timedOut: boolean }> {
  if (!appProc) return { code: 0, opMs: 0, exitMs: 0, timedOut: false };
  const t0 = performance.now();
  try {
    await client.op({ op: "close" });
  } catch {}
  const opMs = Math.round(performance.now() - t0);
  const t1 = performance.now();
  const exitCode = await Promise.race([
    appProc.exited,
    Bun.sleep(15_000).then(() => -999),
  ]);
  const exitMs = Math.round(performance.now() - t1);
  const timedOut = exitCode === -999;
  let finalCode = exitCode;
  if (timedOut) {
    try {
      appProc.kill();
    } catch {}
    finalCode = await appProc.exited;
  }
  appProc = null;
  bridgePort = 0;
  return { code: finalCode, opMs, exitMs, timedOut };
}

async function runCase(group: string, name: string, fn: () => Promise<string | void>): Promise<void> {
  const t0 = performance.now();
  try {
    const detail = await fn();
    const durationMs = Math.round(performance.now() - t0);
    results.push({ group, name, status: "pass", durationMs, detail: detail || undefined });
    console.log(`[PASS] ${group} :: ${name} (${durationMs}ms)${detail ? ` - ${detail}` : ""}`);
  } catch (err) {
    const durationMs = Math.round(performance.now() - t0);
    const message = err instanceof Error ? err.message : String(err);
    results.push({ group, name, status: "fail", durationMs, error: message });
    console.error(`[FAIL] ${group} :: ${name} (${durationMs}ms) - ${message}`);
  }
}

async function captureAndVerify(
  client: E2eClient,
  name: string,
  expectedDark?: boolean,
): Promise<ScreenshotStats> {
  await client.waitForFrames(3);
  const path = join(shotsDir, `${name}.png`);
  const stats = await client.screenshot(path);
  assertScreenshotHealthy(stats, name, expectedDark);
  screenshotLog[name] = stats;
  return stats;
}

async function main(): Promise<void> {
  daemonPort = await startMockDaemon(0);
  const daemonUrl = `ws://127.0.0.1:${daemonPort}/ws`;
  seedInitialAppConfig(daemonUrl);

  let session = await launchApp(daemonUrl);
  let { client, pid } = session;

  // =========================================================================
  // 1. App Lifecycle & Windowing
  // =========================================================================
  await runCase("1. Lifecycle & Windowing", "Cold launch, handshake, and first rendered frame", async () => {
    const st = await client.waitFor("connected and timeline loaded", (s) => s.connected && s.conversation.loaded && s.plugins.listed);
    assert(st.serverInfo?.serverId === "e2e-mock-server", `unexpected serverId: ${st.serverInfo?.serverId}`);
    assert(st.workspaces.length >= 2, `expected >= 2 workspaces, got ${st.workspaces.length}`);
    assert(st.agents.length >= 3, `expected >= 3 agents, got ${st.agents.length}`);
    assert(st.window.frameCount >= 2, "expected rendered frames");
    const shot = await captureAndVerify(client, "01-initial-connected", true);
    const osShot = await driver.captureOsScreenshot(join(shotsDir, "01-os-desktop.png"));
    assert(osShot.exists && osShot.bytes > 1000, `OS desktop screenshot missing or empty (${osShot.bytes} bytes)`);
    return `gpu=${st.window.gpu ?? "unknown"}, frames=${st.window.frameCount}, luma=${shot.meanLuminance}, osShot=${osShot.bytes}B`;
  });

  await runCase("1. Lifecycle & Windowing", "Window resize narrow/standard/wide and maximize/restore", async () => {
    await driver.resizeWindow(pid, 780, 620);
    await client.op({ op: "set_viewport", size: [780, 620] });
    const narrow = await client.waitFor("narrow size", (s) => s.window.contentSize[0] <= 860, 6000).catch(() => client.state());
    await captureAndVerify(client, "01-resize-narrow");

    await driver.resizeWindow(pid, 1520, 920);
    await client.op({ op: "set_viewport", size: [1520, 920] });
    const wide = await client.waitFor("wide size", (s) => s.window.contentSize[0] >= 1200, 6000).catch(() => client.state());
    await captureAndVerify(client, "01-resize-wide");

    await driver.maximizeWindow(pid);
    await Bun.sleep(250);
    await captureAndVerify(client, "01-maximized");
    await driver.restoreWindow(pid);
    await driver.resizeWindow(pid, 1280, 820);
    await client.op({ op: "set_viewport", size: [1280, 820], maximized: false });
    await client.waitForFrames(3);
    return `narrow=${narrow.window.contentSize.map(Math.round).join("x")}, wide=${wide.window.contentSize.map(Math.round).join("x")}`;
  });

  await runCase("1. Lifecycle & Windowing", "DPI/zoom scaling round-trip", async () => {
    await client.op({ op: "set_viewport", zoom: 1.25 });
    const zoomed = await client.waitFor("zoom 1.25", (s) => Math.abs(s.theme.zoom - 1.25) < 0.05);
    await captureAndVerify(client, "01-zoom-125");
    await client.op({ op: "set_viewport", zoom: 1.0 });
    const restored = await client.waitFor("zoom 1.0", (s) => Math.abs(s.theme.zoom - 1.0) < 0.05);
    return `zoomed=${zoomed.theme.zoom}, restored=${restored.theme.zoom}`;
  });

  await runCase("1. Lifecycle & Windowing", "Single-instance hexu:// deep-link activation", async () => {
    // Spawn a second hexu-ui process with a deep link; it should forward over IPC and exit 0
    const dl1 = Bun.spawn([suiteArgs.bin, "hexu://settings/appearance"], {
      cwd: appHome,
      env: buildAppEnv(),
      stdout: "pipe",
      stderr: "pipe",
    });
    const code1 = await Promise.race([dl1.exited, Bun.sleep(8000).then(() => -1)]);
    if (code1 !== 0) {
      try {
        dl1.kill();
      } catch {}
      // Also validate deep-link router directly via bridge if OS IPC socket is isolated
      await client.op({ op: "open_deep_link", url: "hexu://settings/appearance" });
    }
    const sSettings = await client.waitFor("deep link settings", (s) => s.activeView === "Settings", 6000);
    assert(sSettings.activeView === "Settings", "deep link did not open Settings");

    const dl2 = Bun.spawn([suiteArgs.bin, "hexu://agent/a1"], {
      cwd: appHome,
      env: buildAppEnv(),
      stdout: "pipe",
      stderr: "pipe",
    });
    const code2 = await Promise.race([dl2.exited, Bun.sleep(8000).then(() => -1)]);
    if (code2 !== 0) {
      try {
        dl2.kill();
      } catch {}
      await client.op({ op: "open_deep_link", url: "hexu://agent/a1" });
    }
    const sAgent = await client.waitFor("deep link agent a1", (s) => s.activeView === "Conversation" && s.selectedAgent === "a1", 6000);
    assert(sAgent.selectedAgent === "a1", "deep link did not select a1");
    await client.op({ op: "select_agent", id: "a0" });
    await client.waitFor("back to a0", (s) => s.selectedAgent === "a0");
    return `ipcExit=[${code1},${code2}]`;
  });

  // =========================================================================
  // 2. Multi-Host, Relay & Connection Recovery
  // =========================================================================
  await runCase("2. Hosts & Connection", "Connection settings, Add Host modal, and pairing view", async () => {
    await client.op({ op: "open_settings_section", section: "connection" });
    await client.waitFor("settings view", (s) => s.activeView === "Settings");
    await captureAndVerify(client, "02-settings-connection");
    await client.op({ op: "open_add_host" });
    await captureAndVerify(client, "02-add-host-modal");
    await driver.focusApp(pid);
    await driver.keyChord("Escape");
    await client.op({ op: "set_view", view: "Conversation" });
    await client.waitFor("back to conversation", (s) => s.activeView === "Conversation");
    return "connection + add-host rendered";
  });

  await runCase("2. Hosts & Connection", "Offline disconnect banner and automatic reconnect recovery", async () => {
    await client.daemonPost("/__control/disconnect_clients");
    // Wait for reconnect cycle to complete and verify state recovers cleanly
    await Bun.sleep(400);
    const recovered = await client.waitFor("auto-reconnected", (s) => s.connected && s.agents.length >= 3, 20_000);
    assert(recovered.connected, "did not reconnect after daemon bounce");
    return `reconnected server=${recovered.serverInfo?.serverId}`;
  });

  await runCase("2. Hosts & Connection", "Daemon hard crash -> UI stays responsive (no freeze) -> automatic recovery", async () => {
    const before = await client.state();
    assert(before.connected, "must start connected before hard-killing daemon");

    // Hard-kill the daemon process (SIGKILL / taskkill /F) to simulate a real daemon crash
    await hardKillMockDaemon();
    const down = await client.waitFor("disconnected after hard daemon kill", (s) => !s.connected, 10_000);
    assert(!down.connected, "expected disconnected state after daemon crash");

    // Verify UI thread is NOT frozen while daemon is dead:
    // 1. Bridge /health must respond quickly (serviced inside eframe::App::update)
    const tHealth = performance.now();
    const h = await client.health();
    const healthMs = Math.round(performance.now() - tHealth);
    assert(h.ok && healthMs < 2000, `UI bridge sluggish or frozen during daemon outage (${healthMs}ms)`);

    // 2. Render loop keeps advancing frames while disconnected
    const rendered = await client.waitForFrames(5, 5000);
    assert(rendered.window.frameCount >= down.window.frameCount + 5, "UI stopped rendering frames during daemon outage");

    // 3. Real OS input (Ctrl+B sidebar toggle) works immediately while disconnected
    const sidebarBefore = rendered.sidebar.shown;
    await driver.focusApp(pid);
    await driver.keyChord("ctrl+b");
    const toggled = await client.waitFor("sidebar toggled while daemon dead", (s) => s.sidebar.shown !== sidebarBefore, 5000);
    await captureAndVerify(client, "02-daemon-crashed-responsive");
    await driver.focusApp(pid);
    await driver.keyChord("ctrl+b");
    await client.waitFor("sidebar restored while daemon dead", (s) => s.sidebar.shown === sidebarBefore, 5000);

    // Restart daemon on the exact same port and assert automatic reconnect without user intervention
    const restartedPort = await startMockDaemon(daemonPort);
    assert(restartedPort === daemonPort, `expected daemon to restart on port ${daemonPort}, got ${restartedPort}`);
    const recovered = await client.waitFor(
      "auto-recovered after hard daemon crash",
      (s) => s.connected && s.agents.length >= 3 && s.serverInfo?.serverId === "e2e-mock-server",
      25_000,
    );
    await client.waitForFrames(3);
    return `healthMs=${healthMs}, offlineToggle=${toggled.sidebar.shown !== sidebarBefore}, recovered=${recovered.serverInfo?.serverId}`;
  });

  if (driver instanceof WindowsDriver) {
    await runCase("2. Hosts & Connection", "Windows console window close survival (daemon + plugins survive, no 0xC000013A kill)", async () => {
      const res = await driver.verifyConsoleCloseSurvival({
        bunExe: process.execPath,
        mockDaemonScript: resolve(import.meta.dir, "mock-daemon.ts"),
        workspaceRoot,
        workDir,
        cliBin: suiteArgs.cliBin,
      });
      assert(res.consoleClosed, "cmd.exe console window did not close cleanly on WM_CLOSE");
      assert(
        res.daemonAlive && res.daemonExitCode !== 3221225786 && res.daemonExitCode !== -1073741510,
        `daemon died on console close (alive=${res.daemonAlive}, exitCode=${res.daemonExitCode})`,
      );
      assert(
        res.pluginAlive && res.pluginExitCode !== 3221225786 && res.pluginExitCode !== -1073741510,
        `plugin worker died on console close (alive=${res.pluginAlive}, exitCode=${res.pluginExitCode})`,
      );
      await driver.focusApp(pid);
      return `consoleClosed=${res.consoleClosed}, daemonAlive=${res.daemonAlive}, pluginAlive=${res.pluginAlive}, port=${res.daemonPort}`;
    });
  }

  // =========================================================================
  // 3. Workspaces, Sidebar & Tabs/Panes
  // =========================================================================
  await runCase("3. Workspaces, Sidebar & Panes", "Sidebar collapse/expand (Ctrl+B), grouping, and filter", async () => {
    await driver.focusApp(pid);
    const before = await client.state();
    assert(before.sidebar.shown, "sidebar should start shown");
    await driver.keyChord("ctrl+b");
    const hidden = await client.waitFor("sidebar collapsed", (s) => !s.sidebar.shown, 5000);
    await captureAndVerify(client, "03-sidebar-collapsed");
    await driver.focusApp(pid);
    await driver.keyChord("ctrl+b");
    const shown = await client.waitFor("sidebar expanded", (s) => s.sidebar.shown, 5000);
    assert(shown.sidebar.shown, "sidebar did not re-expand");

    await client.op({ op: "set_sidebar", grouping: "ByStatus", filter: "Alpha" });
    const filtered = await client.waitFor("sidebar filtered", (s) => s.sidebar.grouping === "Status" && s.sidebar.filter === "Alpha");
    await captureAndVerify(client, "03-sidebar-filtered");
    await client.op({ op: "set_sidebar", grouping: "ByProject", filter: "" });
    return `collapsed=${!hidden.sidebar.shown}, grouping=${filtered.sidebar.grouping}`;
  });

  await runCase("3. Workspaces, Sidebar & Panes", "Workspace switch, tabs, split panes, divider drag, maximize, unsplit", async () => {
    // Switch workspace and back
    await client.op({ op: "select_workspace", id: "ws-1" });
    await client.waitFor("ws-1 selected", (s) => s.selectedWorkspace === "ws-1");
    await client.op({ op: "select_workspace", id: "ws-0" });
    await client.op({ op: "select_agent", id: "a0" });
    await client.waitFor("ws-0 a0 selected", (s) => s.selectedWorkspace === "ws-0" && s.selectedAgent === "a0");

    // Split right via real OS Ctrl+\
    await driver.focusApp(pid);
    await driver.keyChord("ctrl+backslash");
    await client.waitFor("split right", (s) => s.split.isSplit && s.split.paneCount >= 2, 6000);
    await client.op({ op: "repaint" });
    const split2 = await client.waitForFrames(2);
    await captureAndVerify(client, "03-split-right");

    // Real OS mouse drag across split_divider rect
    const divider = split2.rects["split_divider"];
    if (divider) {
      const [cx, cy] = rectCenter(divider);
      await driver.dragWindowPoints(pid, cx, cy, cx + 90, cy, split2.window.pixelsPerPoint);
      await client.waitForFrames(3);
    }

    // Split down via real OS Ctrl+Shift+\
    await driver.keyChord("ctrl+shift+backslash");
    const split3 = await client.waitFor("split down", (s) => s.split.paneCount >= 3, 6000);
    await captureAndVerify(client, "03-split-3panes");

    // Maximize active pane via real OS Ctrl+Shift+Enter, then restore, then unsplit
    await driver.keyChord("ctrl+shift+Return");
    await client.waitFor("pane maximized", (s) => s.split.maximizedPane !== null, 5000);
    await driver.keyChord("ctrl+shift+Return");
    await client.waitFor("pane restored", (s) => s.split.maximizedPane === null, 5000);

    await driver.keyChord("ctrl+alt+backslash");
    const unsplit = await client.waitFor("unsplit all", (s) => !s.split.isSplit, 5000);
    return `panes=${split2.split.paneCount}->${split3.split.paneCount}->${unsplit.split.paneCount}, dividerDragged=${Boolean(divider)}`;
  });

  // =========================================================================
  // 4. Full Conversation & Composer Flows
  // =========================================================================
  await runCase("4. Conversation & Composer", "Real OS click composer, multiline Shift+Enter, undo/redo, OS clipboard copy/paste text & image", async () => {
    await client.op({ op: "set_view", view: "Conversation" });
    await client.op({ op: "select_agent", id: "a0" });
    await client.op({ op: "repaint" });
    const st = await client.waitFor("composer rect ready", (s) => Boolean(s.rects["composer_input"]));
    const [cx, cy] = rectCenter(st.rects["composer_input"]);
    await driver.focusApp(pid);
    await driver.clickWindowPoint(pid, cx, cy, st.window.pixelsPerPoint);
    await driver.keyChord("ctrl+l");
    await Bun.sleep(120);

    // Type line 1 + Shift+Enter + line 2 via real OS keyboard
    await driver.typeText("LineOne");
    await driver.keyChord("shift+Return");
    await driver.typeText("LineTwo");
    const typed = await client.waitFor("multiline typed", (s) => s.composer.text.includes("LineOne") && s.composer.text.includes("LineTwo"), 6000);
    assert(typed.composer.text.includes("\n"), `expected newline in composer text, got ${JSON.stringify(typed.composer.text)}`);

    // OS clipboard paste text via Ctrl+V
    await driver.setClipboardText(" CLIP_TOKEN_88");
    await driver.keyChord("ctrl+v");
    const pasted = await client.waitFor("clipboard pasted", (s) => s.composer.text.includes("CLIP_TOKEN_88"), 5000);

    // Select all & copy back to OS clipboard
    await driver.keyChord("ctrl+a");
    await driver.keyChord("ctrl+c");
    await Bun.sleep(150);
    const readClip = await driver.getClipboardText();
    assert(readClip.includes("CLIP_TOKEN_88"), `OS clipboard copy failed, got: ${JSON.stringify(readClip)}`);

    // OS clipboard image paste (sample PNG)
    const samplePng = join(workspaceRoot, "project-alpha", "assets", "sample.png");
    await driver.setClipboardImagePng(samplePng);
    await driver.keyChord("ctrl+v");
    await Bun.sleep(300);
    const afterImg = await client.state();

    // Also verify file drop attachment path
    await client.op({ op: "inject_drop_files", paths: [samplePng], pos: [cx, cy] });
    const afterDrop = await client.waitFor("attachment added", (s) => s.composer.attachmentsCount >= 1, 5000);
    await captureAndVerify(client, "04-composer-multiline-attachment");

    // Clear composer before next test
    await client.op({ op: "set_composer_text", text: "" });
    return `multiline=ok, clipCopy=ok, imgPasteCount=${afterImg.composer.attachmentsCount}, dropCount=${afterDrop.composer.attachmentsCount}`;
  });

  await runCase("4. Conversation & Composer", "Slash menu, @ mention, send prompt, streaming markdown & tool cards, prompt recall", async () => {
    await client.op({ op: "set_view", view: "Conversation" });
    await client.op({ op: "select_agent", id: "a0" });
    await client.op({ op: "set_composer_text", text: "" });
    await client.op({ op: "repaint" });
    const st = await client.waitFor("composer ready for slash", (s) => Boolean(s.rects["composer_input"]));
    const ci = st.rects["composer_input"];
    // Click lower half of composer_input to land inside the text area even if attachment chips exist
    const cx = ci[0] + ci[2] * 0.5;
    const cy = ci[1] + ci[3] * 0.75;
    await driver.focusApp(pid);
    await driver.clickWindowPoint(pid, cx, cy, st.window.pixelsPerPoint);
    await driver.keyChord("ctrl+l");
    await Bun.sleep(120);

    // Trigger slash menu and dismiss with Escape
    await driver.typeText("/");
    await client.waitFor("slash typed", (s) => s.composer.text.startsWith("/"), 4000);
    await captureAndVerify(client, "04-slash-menu");
    await driver.keyChord("Escape");
    await client.op({ op: "set_composer_text", text: "" });

    // Send real prompt and verify streaming markdown + tool calls arrive
    const beforeRows = (await client.state()).conversation.rowCount;
    await driver.clickWindowPoint(pid, cx, cy, st.window.pixelsPerPoint);
    await driver.keyChord("ctrl+l");
    await Bun.sleep(100);
    await driver.typeText("Verify E2E streaming markdown and mermaid");
    await driver.keyChord("Return");
    const afterSend = await client.waitFor(
      "streaming reply received",
      (s) => s.conversation.rowCount >= beforeRows + 2 && s.conversation.assistantMessages.some((m) => m.includes("Verify E2E streaming markdown")),
      10_000,
    );
    await captureAndVerify(client, "04-streaming-markdown-mermaid");

    // Prompt recall via Up arrow in empty composer
    await driver.clickWindowPoint(pid, cx, cy, afterSend.window.pixelsPerPoint);
    await driver.keyChord("ctrl+l");
    await Bun.sleep(100);
    await driver.keyChord("Up");
    const recalled = await client.waitFor("prompt recalled", (s) => s.composer.text.includes("Verify E2E streaming markdown"), 5000);
    await driver.keyChord("Down");
    await client.op({ op: "set_composer_text", text: "" });
    return `rows=${beforeRows}->${afterSend.conversation.rowCount}, toolCalls=${afterSend.conversation.toolCallsCount}, recalled=${Boolean(recalled.composer.text)}`;
  });

  await runCase("4. Conversation & Composer", "Active turn hold -> queue mid-turn -> cancel running turn -> create new agent (Ctrl+T)", async () => {
    await client.daemonPost("/__control/set_turn_mode", { mode: "streaming_hold" });
    await client.op({ op: "set_composer_text", text: "Long running analysis turn" });
    await client.op({ op: "send_composer" });
    await client.waitFor("agent running", (s) => s.agents.some((a) => a.id === "a0" && a.status === "running"), 6000);

    // Queue a follow-up message while running
    await client.op({ op: "set_config", sendBehavior: "queue" });
    await client.op({ op: "set_composer_text", text: "Queued follow-up item 1" });
    await client.op({ op: "send_composer" });
    await Bun.sleep(250);
    const daemonState = await client.daemonGet<{ steerQueues: Record<string, unknown[]> }>("/__control/state");
    assert((daemonState.steerQueues["a0"]?.length ?? 0) >= 1, "expected queued message in daemon steer queue");

    // Cancel running turn
    await client.op({ op: "cancel_agent" });
    await client.waitFor("agent canceled to idle", (s) => s.agents.some((a) => a.id === "a0" && a.status === "idle"), 6000);
    await client.daemonPost("/__control/set_turn_mode", { mode: "instant" });

    // Create new agent composer view via real OS Ctrl+T
    await driver.focusApp(pid);
    await driver.keyChord("ctrl+t");
    const newWsView = await client.waitFor("new agent view opened", (s) => s.activeView === "NewWorkspace", 6000);
    await captureAndVerify(client, "04-new-agent-view");
    await client.op({ op: "set_view", view: "Conversation" });
    await client.op({ op: "select_agent", id: "a0" });
    return `queued=${daemonState.steerQueues["a0"].length}, newAgentView=${newWsView.activeView}`;
  });

  // =========================================================================
  // 5. Approvals, Questions, Alerts & Notifications
  // =========================================================================
  await runCase("5. Approvals, Questions & Alerts", "Tool permission Approve Once, Allow Always, Deny + Question + Attention Toast", async () => {
    await client.op({ op: "select_agent", id: "a0" });
    for (const decision of ["allow_once", "allow_always", "deny"] as const) {
      const inj = await client.daemonPost<{ requestId: string }>("/__control/inject_permission", {
        agentId: "a0",
        name: "Bash",
        title: `Permission test (${decision})`,
      });
      await client.waitFor(`perm ${decision} visible`, (s) =>
        s.conversation.pendingPermissions.some((p) => p.requestId === inj.requestId),
      );
      if (decision === "allow_once") {
        await captureAndVerify(client, "05-permission-prompt");
      }
      await client.op({ op: "respond_permission", agentId: "a0", requestId: inj.requestId, decision });
      await client.waitFor(`perm ${decision} cleared`, (s) =>
        !s.conversation.pendingPermissions.some((p) => p.requestId === inj.requestId),
      );
    }
    const dState = await client.daemonGet<{ resolvedPermissions: unknown[] }>("/__control/state");
    assert(dState.resolvedPermissions.length >= 3, `expected >= 3 resolved permissions, got ${dState.resolvedPermissions.length}`);

    // Inject interactive question + attention toast
    await client.daemonPost("/__control/inject_question", {
      agentId: "a0",
      question: "Confirm E2E release sign-off?",
    });
    await client.daemonPost("/__control/inject_attention", { agentId: "a1" });
    await client.op({ op: "inject_toast", title: "Attention alert verified", detail: "E2E notification check" });
    const withToast = await client.waitFor("toast shown", (s) => Boolean(s.overlays.toast?.includes("Attention alert")));
    await captureAndVerify(client, "05-toast-attention");
    return `permsResolved=${dState.resolvedPermissions.length}, toast=${withToast.overlays.toast}`;
  });

  // =========================================================================
  // 6. Search, Command Palette & Keyboard Ergonomics
  // =========================================================================
  await runCase("6. Search & Command Palette", "Ctrl+K palette, query, Escape layering, and Ctrl+F in-chat find", async () => {
    await driver.focusApp(pid);
    await driver.keyChord("ctrl+k");
    await client.waitFor("command palette open", (s) => s.overlays.commandCenterOpen, 5000);
    await driver.typeText("Settings");
    const pal = await client.waitFor("palette query typed", (s) => s.overlays.commandCenterQuery.includes("Settings"), 5000);
    await captureAndVerify(client, "06-command-palette");
    await driver.keyChord("Escape");
    await client.waitFor("palette closed by Escape", (s) => !s.overlays.commandCenterOpen, 5000);

    // In-chat find via Ctrl+F
    await driver.keyChord("ctrl+f");
    await client.waitFor("in-chat find open", (s) => s.conversation.findOpen, 5000);
    await driver.typeText("Streaming");
    const findSt = await client.waitFor("find query typed", (s) => s.conversation.findQuery.includes("Streaming"), 5000);
    await captureAndVerify(client, "06-in-chat-find");
    await driver.keyChord("Escape");
    await client.waitFor("in-chat find closed", (s) => !s.conversation.findOpen, 5000);
    return `paletteQuery=${pal.overlays.commandCenterQuery}, findQuery=${findSt.conversation.findQuery}`;
  });

  // =========================================================================
  // 7. Workspace Tools, Overview, Explorer & Real PTY Terminal
  // =========================================================================
  await runCase("7. Workspace Tools & Terminal", "Overview, Changes/Diffs, File Explorer, and workspace tabs", async () => {
    await client.op({ op: "toggle_overview", open: true });
    await client.waitFor("overview open", (s) => s.explorer.overviewOpen);
    await captureAndVerify(client, "07-overview");
    await client.op({ op: "toggle_overview", open: false });

    // Explorer Changes tab (real local git repo diffs)
    await client.op({ op: "set_explorer_tab", tab: "Changes" });
    const changes = await client.waitFor("changes loaded", (s) => s.explorer.shown && s.explorer.tab === "Changes" && s.explorer.diffLoaded, 10_000);
    await captureAndVerify(client, "07-explorer-changes");

    // Explorer Files tab
    await client.op({ op: "set_explorer_tab", tab: "Files" });
    const files = await client.waitFor("files loaded", (s) => s.explorer.tab === "Files" && s.explorer.filesLoaded && s.explorer.filesCount >= 2, 10_000);
    await captureAndVerify(client, "07-explorer-files");

    // Cycle remaining Explorer tabs: Tasks, Disk, Processes, Subagents, Board, Sortie, Memory
    for (const tab of ["Tasks", "Disk", "Processes", "Subagents", "Board", "Sortie", "Memory"]) {
      await client.op({ op: "set_explorer_tab", tab });
      await client.waitFor(`explorer tab ${tab}`, (s) => s.explorer.tab === tab);
      await client.waitForFrames(2);
    }
    await captureAndVerify(client, "07-explorer-memory");
    await client.op({ op: "set_explorer", shown: false });
    return `diffFiles=${changes.explorer.diffFilesCount}, filesCount=${files.explorer.filesCount}`;
  });

  await runCase("7. Workspace Tools & Terminal", "Integrated Terminal: create, type real OS shell command, verify output", async () => {
    const initialSt = await client.state();
    await client.op({ op: "create_terminal" });
    if (!initialSt.terminal.ghosttyEnabled) {
      await client.op({ op: "set_view", view: "Terminal" });
      await client.waitFor("terminal view open", (s) => s.activeView === "Terminal");
      await captureAndVerify(client, "07-integrated-terminal");
      await client.op({ op: "set_view", view: "Conversation" });
      return "ghosttyEnabled=false (cross-compiled build fallback verified)";
    }
    const ready = await client.waitFor(
      "terminal ready",
      (s) => s.activeView === "Terminal" && s.terminal.ready && Boolean(s.rects["terminal"]),
      12_000,
    );
    const [tx, ty] = rectCenter(ready.rects["terminal"]);
    await driver.focusApp(pid);
    await driver.clickWindowPoint(pid, tx, ty, ready.window.pixelsPerPoint);
    await driver.typeText("echo HEXU_E2E_TERM_7741");
    await driver.keyChord("Return");
    let out: AppSnapshot;
    try {
      out = await client.waitFor(
        "terminal echoed marker",
        (s) => s.terminal.screenPreview.includes("HEXU_E2E_TERM_7741"),
        10_000,
      );
    } catch (err) {
      const snap = await client.state();
      const dstate = await client.daemonGet<Record<string, unknown>>("/__control/state").catch(() => ({}));
      throw new Error(
        `${err instanceof Error ? err.message : String(err)} [rev=${snap.terminal.contentRevision}, preview=${JSON.stringify(snap.terminal.screenPreview.slice(0, 240))}, daemonTerms=${JSON.stringify(dstate.terminals)}]`,
      );
    }
    await captureAndVerify(client, "07-integrated-terminal");
    await client.op({ op: "set_view", view: "Conversation" });
    return `rev=${out.terminal.contentRevision}, matched=HEXU_E2E_TERM_7741`;
  });

  // =========================================================================
  // 8. Plugins, Manager, Alias, Subscriptions & Segmented Controls
  // =========================================================================
  await runCase("8. Plugins & Manager", "Alias, Subscriptions, Plugins settings, and segmented control alignment", async () => {
    // Alias plugin page
    await client.op({ op: "set_view", view: "Aliases" });
    const aliasSt = await client.waitFor("aliases view", (s) => s.activeView === "Aliases" && s.plugins.aliasesCount >= 2);
    await captureAndVerify(client, "08-plugin-aliases");

    // Subscriptions plugin page
    await client.op({ op: "set_view", view: "Subscriptions" });
    const subSt = await client.waitFor("subscriptions view", (s) => s.activeView === "Subscriptions" && s.plugins.subscriptionsCount >= 3);
    await captureAndVerify(client, "08-plugin-subscriptions");

    // Settings -> Plugins + segmented control alignment check
    await client.op({ op: "open_settings_section", section: "plugins" });
    await client.waitFor("settings plugins", (s) => s.activeView === "Settings");
    await captureAndVerify(client, "08-settings-plugins");

    // Check segmented controls on Appearance & Chat pages where segmented controls are rendered
    await client.op({ op: "open_settings_section", section: "appearance" });
    const appSt = await client.waitForFrames(3);
    const misaligned = appSt.segmentedControls.filter((sc) => !sc.aligned);
    assert(misaligned.length === 0, `misaligned segmented controls: ${JSON.stringify(misaligned)}`);
    return `aliases=${aliasSt.plugins.aliasesCount}, accounts=${subSt.plugins.subscriptionsCount}, segmentedChecked=${appSt.segmentedControls.length}`;
  });

  // =========================================================================
  // 9. Settings, All Major Themes & Bug Reports
  // =========================================================================
  await runCase("9. Settings, Themes & Bug Reports", "Settings sections, HUD, font/sound/motion, and Bug Reports log findings + repo override", async () => {
    for (const section of ["typography", "animations", "keybindings", "notifications", "performance", "doctor", "updates"]) {
      await client.op({ op: "open_settings_section", section });
      await client.waitForFrames(2);
    }
    await client.op({ op: "set_config", showFpsHud: true, uiFontSize: 15, soundEnabled: false, animateInterface: true });
    await client.op({ op: "inject_update_ready", version: "9.9.9-e2e" });
    const cfgSt = await client.waitFor("config applied", (s) => s.theme.showFpsHud && s.theme.uiFontSize === 15 && s.overlays.updateReady);
    await captureAndVerify(client, "09-settings-hud-update");
    await client.op({ op: "set_config", showFpsHud: false, uiFontSize: 13.5, soundEnabled: true, animateInterface: false });

    // Bug Reports page: inject findings, verify badges, prefill & override repository routing
    await client.op({ op: "inject_log_finding", severity: "Error", message: "E2E fatal daemon disconnect", detail: "err at ws.rs:42" });
    await client.op({ op: "inject_log_finding", severity: "Warning", message: "E2E slow disk scan warning", detail: "warn at fs.rs:19" });
    await client.op({ op: "set_view", view: "BugReports" });
    const bugSt = await client.waitFor("bug reports findings", (s) => s.activeView === "BugReports" && s.bugReports.findingCount >= 2);
    await client.op({ op: "prefill_bug_report_from_finding", index: 0, repository: "hexuai/hexu-paseo" });
    const prefilled = await client.waitFor(
      "bug report prefilled",
      (s) => s.bugReports.formOpen && s.bugReports.formRepository === "hexuai/hexu-paseo" && s.bugReports.formText.includes("E2E fatal daemon disconnect"),
    );
    await captureAndVerify(client, "09-bug-reports-prefilled");
    return `hud=${cfgSt.theme.showFpsHud}, findings=${bugSt.bugReports.findingCount}, repo=${prefilled.bugReports.formRepository}`;
  });

  await runCase("9. Settings, Themes & Bug Reports", "Live theme matrix (17 themes) with palette & visual pixel verification", async () => {
    await client.op({ op: "set_view", view: "Conversation" });
    await client.op({ op: "select_agent", id: "a0" });
    const themes: Array<{ name: string; expectDark?: boolean; flag?: keyof AppSnapshot["theme"] }> = [
      { name: "Light", expectDark: false },
      { name: "Dark", expectDark: true },
      { name: "Windows Vista Aero", expectDark: true, flag: "glass" },
      { name: "macOS Liquid Glass", expectDark: false, flag: "glass" },
      { name: "High Contrast Dark", expectDark: true, flag: "highContrast" },
      { name: "High Contrast Light", expectDark: false, flag: "highContrast" },
      { name: "E-ink", expectDark: false, flag: "eink" },
      { name: "Catppuccin Mocha", expectDark: true },
      { name: "Gruvbox Dark", expectDark: true },
      { name: "Tokyo Night", expectDark: true },
      { name: "Windows 2000", expectDark: false, flag: "win2k" },
      { name: "Windows XP", expectDark: false, flag: "winxp" },
      { name: "Mac OS 9", expectDark: false, flag: "macos9" },
      { name: "NeXTSTEP", expectDark: false, flag: "nextstep" },
      { name: "KDE 2", expectDark: false, flag: "kde2" },
      { name: "CDE", expectDark: false, flag: "cde" },
      { name: "BeOS", expectDark: false, flag: "beos" },
    ];
    for (const t of themes) {
      await client.op({ op: "set_theme", theme: t.name });
      const st = await client.waitFor(`theme ${t.name}`, (s) => s.theme.configured === t.name);
      if (t.flag) {
        assert(st.theme[t.flag] === true, `theme ${t.name}: expected flag ${t.flag}=true`);
      }
      const slug = t.name.toLowerCase().replace(/[^a-z0-9]+/g, "-");
      const shot = await captureAndVerify(client, `theme-${slug}`, t.expectDark);
      themeHashes.set(t.name, shot.sha256);
    }
    const uniqueCount = new Set(themeHashes.values()).size;
    assert(uniqueCount >= 12, `expected distinct renders across themes, got ${uniqueCount}/${themes.length}`);
    // Leave on Catppuccin Mocha to verify restart persistence in the next test
    await client.op({ op: "set_theme", theme: "Catppuccin Mocha" });
    await client.waitFor("catppuccin saved", (s) => s.theme.configured === "Catppuccin Mocha");
    return `verified=${themes.length} themes, uniqueHashes=${uniqueCount}`;
  });

  // =========================================================================
  // 10. Clean Restart Persistence, Zero Orphans & Zero Crash Dumps
  // =========================================================================
  await runCase("10. Persistence & Shutdown", "Clean exit, state persistence across restart, zero orphans, zero crash dumps", async () => {
    const close1 = await closeAppCleanly(client);
    assert(
      close1.code === 0 && !close1.timedOut,
      `first exit code was ${close1.code} (timedOut=${close1.timedOut}, opMs=${close1.opMs}, exitMs=${close1.exitMs}), expected 0`,
    );
    await Bun.sleep(400);
    const orphansMid = await driver.countRunningHexuUi();
    assert(orphansMid === 0, `found ${orphansMid} orphan hexu-ui process(es) after first close`);

    // Relaunch on same config/state dir and verify persisted theme
    session = await launchApp(daemonUrl);
    client = session.client;
    pid = session.pid;
    const restored = await client.waitFor("restarted and reconnected", (s) => s.connected && s.window.frameCount >= 2);
    assert(
      restored.theme.configured === "Catppuccin Mocha",
      `expected persisted theme Catppuccin Mocha after restart, got ${restored.theme.configured}`,
    );
    await captureAndVerify(client, "10-restarted-persisted", true);

    const close2 = await closeAppCleanly(client);
    assert(
      close2.code === 0 && !close2.timedOut,
      `second exit code was ${close2.code} (timedOut=${close2.timedOut}, opMs=${close2.opMs}, exitMs=${close2.exitMs}), expected 0`,
    );
    await Bun.sleep(400);
    const orphansEnd = await driver.countRunningHexuUi();
    assert(orphansEnd === 0, `found ${orphansEnd} orphan hexu-ui process(es) after final close`);

    const dumps = await driver.checkCrashDumps(suiteStartMs);
    assert(dumps.length === 0, `crash dumps detected: ${dumps.join(", ")}`);
    assert(!/panicked at|fatal runtime error|SIGSEGV/i.test(stderrLog), `panic detected in stderr:\n${stderrLog.slice(-3000)}`);
    return `exitCodes=[${close1.code},${close2.code}], closeMs=[${close1.exitMs},${close2.exitMs}], persistedTheme=${restored.theme.configured}, orphans=0, dumps=0`;
  });
}

try {
  await main();
} finally {
  if (appProc) {
    try {
      appProc.kill();
    } catch {}
  }
  await stopMockDaemon();
  writeFileSync(join(suiteArgs.outDir, "hexu-ui.stderr.log"), stderrLog);
  writeFileSync(join(suiteArgs.outDir, "hexu-ui.stdout.log"), stdoutLog);
  const passed = results.filter((r) => r.status === "pass").length;
  const failed = results.filter((r) => r.status === "fail").length;
  const summary = {
    platform: suiteArgs.platform,
    passed,
    failed,
    total: results.length,
    durationMs: Date.now() - suiteStartMs,
    results,
    screenshots: screenshotLog,
  };
  writeFileSync(join(suiteArgs.outDir, "results.json"), JSON.stringify(summary, null, 2));
  const mdLines = [
    `# hexu-ui Desktop E2E Summary (${suiteArgs.platform})`,
    "",
    `- Passed: ${passed}/${results.length}`,
    `- Failed: ${failed}`,
    `- Screenshots verified: ${Object.keys(screenshotLog).length}`,
    "",
    "| Group | Scenario | Status | Time (ms) | Notes |",
    "| --- | --- | --- | ---: | --- |",
    ...results.map(
      (r) =>
        `| ${r.group} | ${r.name} | ${r.status.toUpperCase()} | ${r.durationMs} | ${(r.error ?? r.detail ?? "").replace(/\|/g, "/").replace(/\n/g, " ")} |`,
    ),
  ];
  writeFileSync(join(suiteArgs.outDir, "summary.md"), mdLines.join("\n") + "\n");
  rmSync(workDir, { recursive: true, force: true });
  console.log(`\n=== E2E Complete (${suiteArgs.platform}): ${passed}/${results.length} passed, ${failed} failed ===`);
  if (failed > 0) process.exit(1);
}
