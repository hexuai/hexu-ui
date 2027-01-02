// Typed HTTP client for hexu-ui's opt-in E2E bridge and mock daemon control API.

export interface ScreenshotStats {
  ok: boolean;
  path: string;
  width: number;
  height: number;
  avgRgb: [number, number, number];
  meanLuminance: number;
  stdDev: number;
  nonUniformRatio: number;
  sha256: string;
}

export interface SegmentedInfo {
  label: string;
  track: [number, number, number, number];
  selected: [number, number, number, number] | null;
  aligned: boolean;
}

export interface AppSnapshot {
  connected: boolean;
  connectionState: string;
  connectionReason: string | null;
  daemonUrl: string;
  serverInfo: { serverId: string; hostname: string; version: string } | null;
  savedHosts: Array<{ id: string; label: string; url: string }>;
  activeView: string;
  selectedWorkspace: string | null;
  selectedAgent: string | null;
  workspaces: Array<{
    id: string;
    name: string;
    title: string | null;
    displayName: string;
    projectId: string | null;
    pinned: boolean;
    directory: string;
    status: string;
  }>;
  agents: Array<{
    id: string;
    title: string | null;
    workspaceId: string | null;
    provider: string;
    model: string | null;
    modeId: string | null;
    thinkingOptionId: string | null;
    status: string;
    requiresAttention: boolean;
    pendingPermissionsCount: number;
  }>;
  tabs: {
    open: string[];
    workspaceTabs: string[];
    pinned: string[];
    groups: Array<{ id: string; name: string; members: string[]; collapsed: boolean }>;
  };
  split: {
    isSplit: boolean;
    paneCount: number;
    activePane: number | null;
    maximizedPane: number | null;
    panes: Array<{ id: number; content: unknown }>;
  };
  sidebar: {
    shown: boolean;
    width: number;
    grouping: string;
    filter: string;
    focusMode: boolean;
    zenMode: boolean;
  };
  explorer: {
    shown: boolean;
    width: number;
    tab: string;
    cwd: string;
    diffLoaded: boolean;
    diffFilesCount: number;
    filesLoaded: boolean;
    filesCount: number;
    previewPath: string | null;
    previewLen: number;
    overviewOpen: boolean;
  };
  composer: {
    text: string;
    attachmentsCount: number;
    activeUploads: number;
    steerQueue: Array<{ id: string; text: string; held: boolean; editable: boolean }>;
    historyCursor: number | null;
    wasEditing: boolean;
  };
  conversation: {
    loaded: boolean;
    rowCount: number;
    userMessages: string[];
    assistantMessages: string[];
    toolCallsCount: number;
    pendingPermissions: Array<{ requestId: string; name: string; kind: string }>;
    questions: Array<{ id: string; question: string }>;
    findOpen: boolean;
    findQuery: string;
  };
  overlays: {
    commandCenterOpen: boolean;
    commandCenterQuery: string;
    commandCenterScope: string;
    toast: string | null;
    updateReady: boolean;
    updateVersion: string | null;
    yoloConfirmOpen: boolean;
    lossQuestionOpen: boolean;
    dropWorkspaceConfirmCount: number;
    pluginLinkOpen: boolean;
  };
  theme: {
    configured: string;
    isDark: boolean;
    bgRgb: [number, number, number];
    sidebarRgb: [number, number, number];
    textRgb: [number, number, number];
    accentRgb: [number, number, number];
    highContrast: boolean;
    eink: boolean;
    win2k: boolean;
    winxp: boolean;
    macos9: boolean;
    nextstep: boolean;
    kde2: boolean;
    cde: boolean;
    beos: boolean;
    glass: boolean;
    uiFontSize: number;
    codeFontSize: number;
    zoom: number;
    animateInterface: boolean;
    soundEnabled: boolean;
    showFpsHud: boolean;
    density: string;
  };
  terminal: {
    ghosttyEnabled: boolean;
    tabCount: number;
    selectedId: string | null;
    ready: boolean;
    contentRevision: number;
    error: string | null;
    findOpen: boolean;
    screenPreview: string;
  };
  plugins: {
    listed: boolean;
    count: number;
    items: Array<{ id: string; enabled: boolean; status: string }>;
    aliasesCount: number;
    aliases: Record<string, string>;
    subscriptionsCount: number;
    managerAvailable: boolean;
    managerName: string;
    managerMemoryCount: number;
  };
  bugReports: {
    findingCount: number;
    findings: Array<{ component: string; severity: string; message: string; count: number }>;
    formOpen: boolean;
    formRepository: string;
    formText: string;
  };
  window: {
    contentSize: [number, number];
    innerSize: [number, number] | null;
    outerPosition: [number, number] | null;
    maximized: boolean;
    minimized: boolean;
    focused: boolean;
    pixelsPerPoint: number;
    nativePixelsPerPoint: number;
    title: string;
    gpu: string | null;
    frameCount: number;
    emaCpuUs: number;
  };
  rects: Record<string, [number, number, number, number]>;
  segmentedControls: SegmentedInfo[];
}

export class E2eClient {
  constructor(
    public readonly bridgeBase: string,
    public readonly daemonBase: string,
  ) {}

  async health(): Promise<{ ok: boolean; pid: number; frameCount: number; connected: boolean; gpu: string | null }> {
    const res = await fetch(`${this.bridgeBase}/health`);
    if (!res.ok) throw new Error(`bridge /health failed: ${res.status}`);
    return (await res.json()) as { ok: boolean; pid: number; frameCount: number; connected: boolean; gpu: string | null };
  }

  async state(): Promise<AppSnapshot> {
    const res = await fetch(`${this.bridgeBase}/state`);
    if (!res.ok) throw new Error(`bridge /state failed: ${res.status}`);
    return (await res.json()) as AppSnapshot;
  }

  async op(body: Record<string, unknown>): Promise<Record<string, unknown>> {
    const res = await fetch(`${this.bridgeBase}/op`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    const data = (await res.json()) as Record<string, unknown>;
    if (!res.ok) throw new Error(`bridge /op ${String(body.op)} failed: ${JSON.stringify(data)}`);
    return data;
  }

  async screenshot(path: string): Promise<ScreenshotStats> {
    const res = await fetch(`${this.bridgeBase}/screenshot`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ path }),
    });
    const data = (await res.json()) as ScreenshotStats & { error?: string };
    if (!res.ok || !data.ok) throw new Error(`bridge /screenshot failed: ${JSON.stringify(data)}`);
    return data;
  }

  async daemonGet<T = Record<string, unknown>>(path: string): Promise<T> {
    const res = await fetch(`${this.daemonBase}${path}`);
    if (!res.ok) throw new Error(`daemon GET ${path} failed: ${res.status}`);
    return (await res.json()) as T;
  }

  async daemonPost<T = Record<string, unknown>>(path: string, body: Record<string, unknown> = {}): Promise<T> {
    const res = await fetch(`${this.daemonBase}${path}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!res.ok) throw new Error(`daemon POST ${path} failed: ${res.status}`);
    return (await res.json()) as T;
  }

  async waitFor(
    label: string,
    predicate: (s: AppSnapshot) => boolean,
    timeoutMs = 15_000,
    intervalMs = 80,
  ): Promise<AppSnapshot> {
    const deadline = Date.now() + timeoutMs;
    let last: AppSnapshot | undefined;
    let lastErr: unknown;
    while (Date.now() < deadline) {
      try {
        last = await this.state();
        if (predicate(last)) return last;
      } catch (err) {
        lastErr = err;
      }
      await Bun.sleep(intervalMs);
    }
    throw new Error(
      `Timed out waiting for "${label}" after ${timeoutMs}ms` +
        (last
          ? ` (view=${last.activeView}, conn=${last.connectionState}, agent=${last.selectedAgent}, frames=${last.window.frameCount})`
          : ` (lastErr=${String(lastErr)})`),
    );
  }

  async waitForFrames(delta = 3, timeoutMs = 8_000): Promise<AppSnapshot> {
    const before = (await this.state()).window.frameCount;
    await this.op({ op: "repaint" });
    return this.waitFor(`+${delta} frames`, (s) => s.window.frameCount >= before + delta, timeoutMs, 50);
  }
}

export function assertScreenshotHealthy(stats: ScreenshotStats, label: string, expectedDark?: boolean): void {
  if (stats.width < 400 || stats.height < 300) {
    throw new Error(`${label}: invalid screenshot dimensions ${stats.width}x${stats.height}`);
  }
  if (stats.nonUniformRatio < 0.01 || stats.stdDev < 1.5) {
    throw new Error(
      `${label}: blank or flat screenshot (nonUniform=${stats.nonUniformRatio}, stdDev=${stats.stdDev}, avgRgb=${stats.avgRgb.join(",")})`,
    );
  }
  if (expectedDark === true && stats.meanLuminance > 155) {
    throw new Error(`${label}: expected dark theme luminance <= 155, got ${stats.meanLuminance}`);
  }
  if (expectedDark === false && stats.meanLuminance < 110) {
    throw new Error(`${label}: expected light theme luminance >= 110, got ${stats.meanLuminance}`);
  }
}
