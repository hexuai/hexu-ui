// Deterministic mock Hexu/Paseo daemon for desktop UI E2E testing.
// Serves WebSocket protocol at /ws and HTTP test control API at /__control/*.
// Usage: bun e2e/mock-daemon.ts [--port 0] [--root /path/to/workspace] [--port-file /path/to/port]

import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { basename, join, relative, resolve } from "node:path";

interface CliOpts {
  port: number;
  root: string;
  portFile?: string;
}

function parseArgs(): CliOpts {
  const args = Bun.argv.slice(2);
  let port = Number(process.env.PORT ?? 0);
  let root = process.env.ROOT ?? process.cwd();
  let portFile = process.env.PORT_FILE;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--port" && args[i + 1]) port = Number(args[++i]);
    else if (args[i] === "--root" && args[i + 1]) root = args[++i];
    else if (args[i] === "--port-file" && args[i + 1]) portFile = args[++i];
  }
  return { port, root: resolve(root), portFile };
}

const opts = parseArgs();
const BASE_TS = Date.UTC(2026, 11, 28, 12, 0, 0);
let tickSeq = 1;
const isoAt = (offsetSec: number) => new Date(BASE_TS + offsetSec * 1000).toISOString();
const nowIso = () => new Date().toISOString();

interface MockWorkspace {
  id: string;
  name: string;
  title: string | null;
  projectId: string;
  projectDisplayName: string;
  projectRootPath: string;
  workspaceDirectory: string;
  workspaceKind: string;
  status: string;
  pinnedAt: string | null;
  archivedAt: string | null;
  updatedAt: string;
}

interface MockPermission {
  id: string;
  provider: string;
  name: string;
  kind: string;
  title: string;
  description: string;
  input: Record<string, unknown>;
}

interface MockAgent {
  id: string;
  title: string;
  provider: string;
  model: string;
  modeId: string;
  thinkingOptionId: string;
  options: Record<string, unknown>;
  workspaceId: string;
  cwd: string;
  status: string;
  requiresAttention: boolean;
  archivedAt: string | null;
  updatedAt: string;
  pendingPermissions: MockPermission[];
}

interface MockTimelineRow {
  seq: number;
  timestamp: string;
  item: Record<string, unknown>;
}

interface MockQuestion {
  id: string;
  question: string;
  options?: string[];
  answer: string | null;
}

interface MockQueueItem {
  id: string;
  text: string;
  held: boolean;
  editable: boolean;
  state: "queued" | "dispatching";
}

interface MockPlugin {
  id: string;
  name: string;
  description: string;
  path: string;
  enabled: boolean;
  status: string;
  metadata: Record<string, unknown>;
}

interface MockTerminal {
  id: string;
  name: string;
  title: string;
  cwd: string;
  workspaceId: string | null;
  slot: number;
  subscriptionId: string | null;
  proc: ReturnType<typeof Bun.spawn> | null;
  outputLog: string;
  inputLog: string;
}

const project0 = join(opts.root, "project-alpha");
const project1 = join(opts.root, "project-beta");

const workspaces = new Map<string, MockWorkspace>();
const archivedWorkspaces = new Map<string, MockWorkspace>();
const agents = new Map<string, MockAgent>();
const timelines = new Map<string, MockTimelineRow[]>();
const questionsByAgent = new Map<string, MockQuestion[]>();
const steerQueues = new Map<string, MockQueueItem[]>();
const terminals = new Map<string, MockTerminal>();
const pluginStorageFiles = new Map<string, Map<string, string>>();
const aliasesMap = new Map<string, string>([
  ["fix", "Investigate the failure and propose a minimal fix with tests."],
  ["review", "Review the active diff for regressions and edge cases."],
]);
const managerMemories: Array<{
  key: string;
  value: string;
  category: string;
  tags: string[];
  createdAt: string;
  updatedAt: string;
}> = [
  {
    key: "preferred_test_cmd",
    value: "cargo test --locked",
    category: "workflow",
    tags: ["rust", "ci"],
    createdAt: isoAt(10),
    updatedAt: isoAt(20),
  },
];

let managerName = "Manager";
let turnMode: "instant" | "streaming_hold" | "permission_turn" | "question_turn" = "instant";
let seqCounter = 500;
let reqCounter = 1;
let terminalSlotCounter = 1;
const recordedEvents: Array<{ ts: number; type: string; payload: unknown }> = [];
const resolvedPermissions: Array<{ agentId: string; requestId: string; decision: unknown }> = [];
const answeredQuestions: Array<{ agentId: string; questionId: string; answer: string }> = [];
const activeWs = new Set<Bun.ServerWebSocket<unknown>>();
let daemonConfig: Record<string, unknown> = {
  agentProfiles: [
    {
      id: "profile-fast",
      name: "Fast Reviewer",
      provider: "claude",
      model: "claude-sonnet-4-5",
      modeId: "default",
      thinkingOptionId: "medium",
    },
  ],
  git: { useUgit: false },
  usage: { enabled: true },
  worktrees: { enabled: true },
  tools: { groups: { browser: true } },
  agentShell: null,
  defaultAgentShell: process.platform === "win32" ? "powershell.exe" : "/bin/sh",
  availableAgentShells:
    process.platform === "win32" ? ["powershell.exe", "cmd.exe"] : ["/bin/sh", "/bin/bash"],
  envOverrides: {},
  providers: {},
};

const plugins: MockPlugin[] = [
  {
    id: "manager",
    name: "Manager",
    description: "Workspace memory and UI automation assistant",
    path: join(opts.root, "plugins/manager"),
    enabled: true,
    status: "running",
    metadata: { version: "1.0.0" },
  },
  {
    id: "alias",
    name: "Alias",
    description: "Slash command prompt aliases",
    path: join(opts.root, "plugins/alias"),
    enabled: true,
    status: "running",
    metadata: { version: "1.0.0" },
  },
  {
    id: "subscriptions",
    name: "Subscriptions",
    description: "Multi-account routing and quota tracking",
    path: join(opts.root, "plugins/subscriptions"),
    enabled: true,
    status: "running",
    metadata: { version: "1.0.0" },
  },
  {
    id: "sortie",
    name: "Sortie",
    description: "Disposable cloud execution sessions",
    path: join(opts.root, "plugins/sortie"),
    enabled: true,
    status: "running",
    metadata: { version: "1.0.0" },
  },
  {
    id: "cleanup",
    name: "Cleanup",
    description: "Workspace hygiene and scratch cleanup",
    path: join(opts.root, "plugins/cleanup"),
    enabled: false,
    status: "disabled",
    metadata: { version: "1.0.0" },
  },
];

let subscriptionAccounts = [
  {
    id: "acct-claude-primary",
    family: "claude",
    label: "Claude Pro Primary",
    email: "dev@example.invalid",
    enabled: true,
    active: true,
    plan: "pro",
    usagePercent: 24,
  },
  {
    id: "acct-claude-backup",
    family: "claude",
    label: "Claude Max Backup",
    email: "backup@example.invalid",
    enabled: true,
    active: false,
    plan: "max",
    usagePercent: 8,
  },
  {
    id: "acct-codex-main",
    family: "codex",
    label: "Codex Team",
    email: "team@example.invalid",
    enabled: true,
    active: true,
    plan: "team",
    usagePercent: 15,
  },
];

const richMarkdownReply = [
  "## Streaming Verification Report",
  "",
  "This response verifies **headings**, *emphasis*, inline `code`, lists, tables, Mermaid diagrams, and links.",
  "",
  "- First verified bullet item",
  "- Second item with [Hexu Docs](https://hexu.ai/docs)",
  "",
  "| Check | Status | Latency |",
  "| --- | --- | --- |",
  "| Layout | Pass | 0.4 ms |",
  "| Render | Pass | 0.8 ms |",
  "",
  "```rust",
  "pub fn verify_frame(ms: f32) -> bool {",
  "    ms < 16.6",
  "}",
  "```",
  "",
  "```mermaid",
  "flowchart LR",
  "    Input[OS Event] --> UI[hexu-ui]",
  "    UI --> Daemon[Mock Daemon]",
  "    Daemon --> UI",
  "```",
].join("\n");

function seedFixtureData(): void {
  // Ensure fixture workspace files exist on disk for File Explorer & git Changes tests
  for (const dir of [project0, project1]) {
    mkdirSync(join(dir, "src"), { recursive: true });
    mkdirSync(join(dir, "docs"), { recursive: true });
    mkdirSync(join(dir, "assets"), { recursive: true });
  }
  writeFileSync(
    join(project0, "README.md"),
    "# Project Alpha\n\nFixture repository for desktop E2E verification.\n\n- Code preview\n- Diff viewer\n",
  );
  writeFileSync(
    join(project0, "src", "main.rs"),
    'fn main() {\n    println!("hello from project-alpha");\n}\n',
  );
  writeFileSync(
    join(project0, "src", "large_fixture.txt"),
    Array.from({ length: 1200 }, (_, i) => `line ${String(i + 1).padStart(4, "0")}: fixture payload content`).join("\n") + "\n",
  );
  // Minimal valid 4x4 PNG for image preview testing
  const pngB64 =
    "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEElEQVR4nGP4z8AARwzEcQAf8gP/x1aI0QAAAABJRU5ErkJggg==";
  writeFileSync(join(project0, "assets", "sample.png"), Buffer.from(pngB64, "base64"));

  // Initialize git repo in project0 when git is installed on the host/guest
  if (!existsSync(join(project0, ".git")) && Bun.which("git")) {
    const gitEnv = {
      ...process.env,
      GIT_CONFIG_NOSYSTEM: "1",
      GIT_CONFIG_GLOBAL: process.platform === "win32" ? "NUL" : "/dev/null",
    };
    const runGit = (args: string[]) => {
      try {
        Bun.spawnSync(["git", "-c", "user.name=E2E", "-c", "user.email=e2e@example.invalid", ...args], {
          cwd: project0,
          env: gitEnv,
        });
      } catch {
        // Optional when git is absent; binary diff stream still serves fixture diffs
      }
    };
    runGit(["init", "-q"]);
    runGit(["add", "."]);
    runGit(["commit", "-qm", "Initial fixture commit"]);
    // Create unstaged modification and staged modification for Changes viewer
    writeFileSync(
      join(project0, "src", "main.rs"),
      'fn main() {\n    println!("hello from project-alpha v2");\n    let verified = true;\n    assert!(verified);\n}\n',
    );
    writeFileSync(join(project0, "src", "staged_helper.rs"), "pub fn staged_sum(a: i32, b: i32) -> i32 { a + b }\n");
    runGit(["add", "src/staged_helper.rs"]);
  }

  workspaces.set("ws-0", {
    id: "ws-0",
    name: "main",
    title: "Alpha Main",
    projectId: "proj-alpha",
    projectDisplayName: "project-alpha",
    projectRootPath: project0,
    workspaceDirectory: project0,
    workspaceKind: "local",
    status: "running",
    pinnedAt: null,
    archivedAt: null,
    updatedAt: isoAt(100),
  });
  workspaces.set("ws-1", {
    id: "ws-1",
    name: "feat/ui-tests",
    title: "Beta Feature",
    projectId: "proj-beta",
    projectDisplayName: "project-beta",
    projectRootPath: project1,
    workspaceDirectory: project1,
    workspaceKind: "worktree",
    status: "idle",
    pinnedAt: null,
    archivedAt: null,
    updatedAt: isoAt(90),
  });

  agents.set("a0", {
    id: "a0",
    title: "Primary E2E Agent",
    provider: "claude",
    model: "claude-sonnet-4-5",
    modeId: "default",
    thinkingOptionId: "medium",
    options: { speed: "standard", plan: false },
    workspaceId: "ws-0",
    cwd: project0,
    status: "idle",
    requiresAttention: false,
    archivedAt: null,
    updatedAt: isoAt(120),
    pendingPermissions: [],
  });
  agents.set("a1", {
    id: "a1",
    title: "Secondary Review Agent",
    provider: "codex",
    model: "gpt-5.4",
    modeId: "auto",
    thinkingOptionId: "high",
    options: { speed: "fast" },
    workspaceId: "ws-0",
    cwd: project0,
    status: "idle",
    requiresAttention: false,
    archivedAt: null,
    updatedAt: isoAt(110),
    pendingPermissions: [],
  });
  agents.set("a2", {
    id: "a2",
    title: "Beta Workspace Agent",
    provider: "claude",
    model: "claude-opus-4-5",
    modeId: "plan",
    thinkingOptionId: "low",
    options: {},
    workspaceId: "ws-1",
    cwd: project1,
    status: "idle",
    requiresAttention: false,
    archivedAt: null,
    updatedAt: isoAt(95),
    pendingPermissions: [],
  });

  timelines.set("a0", [
    {
      seq: 1,
      timestamp: isoAt(10),
      item: { type: "user_message", text: "Summarize the authentication refresh fix and verify diff." },
    },
    {
      seq: 2,
      timestamp: isoAt(12),
      item: {
        type: "tool_call",
        callId: "tc-read-1",
        name: "Read",
        status: "completed",
        detail: { type: "read", filePath: "src/main.rs" },
      },
    },
    {
      seq: 3,
      timestamp: isoAt(14),
      item: {
        type: "tool_call",
        callId: "tc-edit-1",
        name: "Edit",
        status: "completed",
        detail: {
          type: "edit",
          filePath: "src/main.rs",
          unifiedDiff: "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,3 +1,5 @@\n fn main() {\n-    println!(\"hello\");\n+    println!(\"hello from project-alpha v2\");\n+    let verified = true;\n }\n",
        },
      },
    },
    {
      seq: 4,
      timestamp: isoAt(16),
      item: {
        type: "tool_call",
        callId: "tc-bash-1",
        name: "Bash",
        status: "completed",
        detail: { type: "shell", command: "cargo test --locked", output: "test result: ok. 12 passed\n" },
      },
    },
    {
      seq: 5,
      timestamp: isoAt(18),
      item: {
        type: "assistant_message",
        messageId: "msg-init-0",
        text: richMarkdownReply,
      },
    },
  ]);
  timelines.set("a1", [
    {
      seq: 1,
      timestamp: isoAt(20),
      item: { type: "user_message", text: "Check secondary tab search token QUARTZ_NEEDLE_77." },
    },
    {
      seq: 2,
      timestamp: isoAt(22),
      item: { type: "assistant_message", messageId: "msg-init-1", text: "Confirmed token QUARTZ_NEEDLE_77 in secondary review agent." },
    },
  ]);
  timelines.set("a2", [
    {
      seq: 1,
      timestamp: isoAt(25),
      item: { type: "user_message", text: "Inspect Beta workspace layout." },
    },
    {
      seq: 2,
      timestamp: isoAt(27),
      item: { type: "assistant_message", messageId: "msg-init-2", text: "Beta workspace is ready." },
    },
  ]);

  pluginStorageFiles.set(
    "alias",
    new Map([
      ["aliases.json", JSON.stringify({ aliases: Object.fromEntries(aliasesMap) }, null, 2)],
      ["notes.txt", "Alias plugin fixture data file"],
    ]),
  );
  pluginStorageFiles.set(
    "manager",
    new Map([["memory.json", JSON.stringify(managerMemories, null, 2)]]),
  );
}

seedFixtureData();

function providerSnapshot() {
  return [
    {
      provider: "claude",
      label: "Claude",
      enabled: true,
      available: true,
      defaultModel: "claude-sonnet-4-5",
      models: [
        { id: "claude-sonnet-4-5", label: "Claude Sonnet 4.5", default: true },
        { id: "claude-opus-4-5", label: "Claude Opus 4.5" },
        { id: "claude-haiku-4-5", label: "Claude Haiku 4.5" },
      ],
      modes: [
        { id: "default", label: "Ask" },
        { id: "auto", label: "Auto Edit" },
        { id: "plan", label: "Plan" },
      ],
      thinkingOptions: [
        { id: "low", label: "Low" },
        { id: "medium", label: "Medium" },
        { id: "high", label: "High" },
      ],
    },
    {
      provider: "codex",
      label: "Codex",
      enabled: true,
      available: true,
      defaultModel: "gpt-5.4",
      models: [
        { id: "gpt-5.4", label: "GPT-5.4", default: true },
        { id: "gpt-5.4-mini", label: "GPT-5.4 Mini" },
      ],
      modes: [
        { id: "default", label: "Ask" },
        { id: "auto", label: "Full Auto" },
        { id: "plan", label: "Plan" },
      ],
      thinkingOptions: [
        { id: "low", label: "Low" },
        { id: "medium", label: "Medium" },
        { id: "high", label: "High" },
      ],
    },
  ];
}

function providerControlsFor(_provider: string) {
  return [
    {
      type: "select",
      key: "speed",
      label: "Speed",
      choices: [
        { value: "standard", label: "Standard" },
        { value: "fast", label: "Fast" },
      ],
      defaultValue: "standard",
    },
    {
      type: "toggle",
      key: "plan",
      label: "Plan mode",
      defaultValue: false,
    },
  ];
}

function agentSnapshot(a: MockAgent) {
  const prov = providerSnapshot().find((p) => p.provider === a.provider) ?? providerSnapshot()[0];
  return {
    id: a.id,
    provider: a.provider,
    model: a.model,
    cwd: a.cwd,
    workspaceId: a.workspaceId,
    createdAt: isoAt(0),
    updatedAt: a.updatedAt,
    status: a.status,
    title: a.title,
    labels: {},
    archivedAt: a.archivedAt,
    requiresAttention: a.requiresAttention,
    currentModeId: a.modeId,
    availableModes: prov.modes,
    thinkingOptionId: a.thinkingOptionId,
    effectiveThinkingOptionId: a.thinkingOptionId,
    availableThinkingOptions: prov.thinkingOptions,
    controls: providerControlsFor(a.provider),
    options: a.options,
    pendingPermissions: a.pendingPermissions,
    lastUsage: {
      inputTokens: 12450,
      outputTokens: 1840,
      contextWindowMaxTokens: 200000,
      contextWindowUsedTokens: 42000,
    },
  };
}

function agentDirectoryEntry(a: MockAgent) {
  const ws = workspaces.get(a.workspaceId);
  return {
    agent: agentSnapshot(a),
    project: {
      projectKey: ws?.projectId ?? "proj-alpha",
      projectName: ws?.projectDisplayName ?? "project-alpha",
    },
  };
}

function sendJson(ws: Bun.ServerWebSocket<unknown>, type: string, payload: unknown): void {
  ws.send(JSON.stringify({ type: "session", message: { type, payload } }));
}

function broadcastJson(type: string, payload: unknown): void {
  const frame = JSON.stringify({ type: "session", message: { type, payload } });
  for (const ws of activeWs) {
    try {
      ws.send(frame);
    } catch {
      activeWs.delete(ws);
    }
  }
}

function broadcastBinary(bytes: Uint8Array): void {
  for (const ws of activeWs) {
    try {
      ws.sendBinary(bytes);
    } catch {
      activeWs.delete(ws);
    }
  }
}

function encodeVarUint(n: number, out: number[]): void {
  let v = n >>> 0;
  while (v >= 0x80) {
    out.push((v & 0x7f) | 0x80);
    v >>>= 7;
  }
  out.push(v);
}

function encodeBinText(s: string, out: number[]): void {
  const bytes = new TextEncoder().encode(s);
  encodeVarUint(bytes.length, out);
  for (const b of bytes) out.push(b);
}

function sendFixtureDiffStream(ws: Bun.ServerWebSocket<unknown>, slot: number, revision = 1): void {
  // 0x40 BEGIN frame
  const begin: number[] = [0x40, slot, 1];
  encodeVarUint(revision, begin);
  encodeVarUint(0, begin); // base_revision
  encodeBinText("", begin);
  encodeBinText("", begin);
  encodeBinText("", begin);
  encodeVarUint(2, begin); // 2 files
  // File 1: src/main.rs (modified: change=1)
  encodeBinText("src/main.rs", begin);
  encodeBinText("", begin);
  begin.push(1, 0); // change=1 (modified), is_binary=0
  encodeVarUint(3, begin); // additions
  encodeVarUint(1, begin); // deletions
  begin.push(1); // has_body=1
  // File 2: src/staged_helper.rs (added: change=0)
  encodeBinText("src/staged_helper.rs", begin);
  encodeBinText("", begin);
  begin.push(0, 0); // change=0 (new), is_binary=0
  encodeVarUint(1, begin);
  encodeVarUint(0, begin);
  begin.push(1);
  ws.sendBinary(new Uint8Array(begin));

  // 0x41 BODIES frame
  const bodies: number[] = [0x41, slot, 1];
  encodeVarUint(revision, bodies);
  encodeVarUint(2, bodies); // 2 file bodies
  // Body 1: src/main.rs
  encodeBinText("src/main.rs", bodies);
  encodeVarUint(1, bodies); // 1 hunk
  encodeVarUint(1, bodies); // old_start
  encodeVarUint(3, bodies); // old_count
  encodeVarUint(1, bodies); // new_start
  encodeVarUint(5, bodies); // new_count
  encodeVarUint(5, bodies); // 5 lines
  for (const [kind, content] of [
    [0, "fn main() {"],
    [2, '    println!("hello from project-alpha");'],
    [1, '    println!("hello from project-alpha v2");'],
    [1, "    let verified = true;"],
    [1, "    assert!(verified);"],
  ] as const) {
    bodies.push(kind);
    encodeBinText(content, bodies);
    encodeVarUint(0, bodies); // 0 highlight runs
  }
  // Body 2: src/staged_helper.rs
  encodeBinText("src/staged_helper.rs", bodies);
  encodeVarUint(1, bodies); // 1 hunk
  encodeVarUint(0, bodies);
  encodeVarUint(0, bodies);
  encodeVarUint(1, bodies);
  encodeVarUint(1, bodies);
  encodeVarUint(1, bodies);
  bodies.push(1);
  encodeBinText("pub fn staged_sum(a: i32, b: i32) -> i32 { a + b }", bodies);
  encodeVarUint(0, bodies);
  ws.sendBinary(new Uint8Array(bodies));

  // 0x42 END frame
  const end: number[] = [0x42, slot, 1];
  encodeVarUint(revision, end);
  end.push(0); // flag byte
  encodeVarUint(0, end); // omitted count = 0
  end.push(0); // failed = 0
  encodeBinText("", end); // error message
  ws.sendBinary(new Uint8Array(end));
}

function encodeTerminalFrame(opcode: number, slot: number, payload: Uint8Array): Uint8Array {
  const buf = new Uint8Array(2 + payload.length);
  buf[0] = opcode;
  buf[1] = slot;
  buf.set(payload, 2);
  return buf;
}

function pushTimelineItem(agentId: string, item: Record<string, unknown>): number {
  const list = timelines.get(agentId) ?? [];
  const seq = ++seqCounter;
  const ts = nowIso();
  list.push({ seq, timestamp: ts, item });
  timelines.set(agentId, list);
  broadcastJson("agent_stream", {
    agentId,
    timestamp: ts,
    epoch: "e1",
    seq,
    event: { type: "timeline", item },
  });
  return seq;
}

function broadcastAgentUpsert(a: MockAgent): void {
  a.updatedAt = nowIso();
  broadcastJson("agent_update", { kind: "upsert", ...agentDirectoryEntry(a) });
}

function broadcastWorkspaceUpsert(ws: MockWorkspace): void {
  ws.updatedAt = nowIso();
  broadcastJson("workspace_update", { kind: "upsert", workspace: ws });
}

function listDirectoryEntries(cwd: string, relPath: string): Array<Record<string, unknown>> {
  const target = relPath ? resolve(cwd, relPath) : resolve(cwd);
  if (!existsSync(target)) return [];
  const names = readdirSync(target).filter((n) => n !== ".git");
  return names.map((name) => {
    const full = join(target, name);
    const st = statSync(full);
    const rel = relative(cwd, full).replaceAll("\\", "/");
    return {
      name,
      path: rel,
      kind: st.isDirectory() ? "directory" : "file",
      size: st.size,
      modifiedAt: st.mtime.toISOString(),
    };
  });
}

function spawnShellForTerminal(term: MockTerminal): void {
  const cmd =
    process.platform === "win32"
      ? ["cmd.exe", "/Q"]
      : ["/bin/sh"];
  const proc = Bun.spawn(cmd, {
    cwd: existsSync(term.cwd) ? term.cwd : opts.root,
    stdin: "pipe",
    stdout: "pipe",
    stderr: "pipe",
    env: {
      ...process.env,
      TERM: "xterm-256color",
    },
  });
  term.proc = proc;

  const pipeStream = async (stream: ReadableStream<Uint8Array> | null) => {
    if (!stream) return;
    const reader = stream.getReader();
    const dec = new TextDecoder();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value && value.length > 0) {
          term.outputLog += dec.decode(value, { stream: true });
          // Normalize bare LF to CRLF so raw pipe shells render cleanly in VT100
          const text = dec.decode(value).replace(/\r?\n/g, "\r\n");
          const bytes = new TextEncoder().encode(text);
          broadcastBinary(encodeTerminalFrame(0x01, term.slot, bytes));
        }
      }
    } catch {
      // stream closed
    }
  };
  void pipeStream(proc.stdout as ReadableStream<Uint8Array>);
  void pipeStream(proc.stderr as ReadableStream<Uint8Array>);
}

function handleMessage(ws: Bun.ServerWebSocket<unknown>, raw: string): void {
  let msg: Record<string, unknown>;
  try {
    msg = JSON.parse(raw);
  } catch {
    return;
  }
  if (msg.type === "hello") {
    recordedEvents.push({ ts: Date.now(), type: "hello", payload: msg });
    return sendJson(ws, "status", {
      status: "server_info",
      serverId: "e2e-mock-server",
      hostname: "e2e-mock-host",
      version: "0.24.0-e2e",
      wireProtocolVersion: 0,
      features: {
        mcpLifecycle: true,
        pluginRegistry: true,
        pluginStorage: true,
        workspaceBoard: true,
        workspaceBoardPins: true,
        workspaceBoardThreads: true,
        providerSwitching: true,
        imperativeProviderSwitch: true,
        agentMessageQueue: true,
        steerQueueCrud: true,
        agentHistorySearch: true,
        search: { transcripts: true },
        agentForkContext: true,
        agentDetach: true,
        agentBackgroundWork: true,
        agentBackgroundWorkStop: true,
        workspaceArchiveUndo: true,
        workspaceArchiveWarnings: true,
        skillManagement: true,
        terminalCreateWithId: true,
        terminalStreamResume: true,
        lanPairing: true,
        connectedHosts: true,
        relayControls: true,
        daemonStatusRpc: true,
        daemonAccounts: true,
        providerOptionControls: true,
        asyncQuestions: true,
        agentConfigApply: true,
        agentProfiles: true,
        uploadedImageAttachments: true,
        clipboardSync: true,
        fsEntryOps: true,
        fsEntryDuplicate: true,
        checkoutDiscardChanges: true,
        workspaceMarkUnread: true,
        databaseCompaction: true,
        turbopaseo: 0,
      },
    });
  }

  const m = (msg.message ?? {}) as Record<string, unknown>;
  const mType = String(m.type ?? "");
  const reqId = typeof m.requestId === "string" ? m.requestId : `r-${++reqCounter}`;
  if (mType !== "ping") {
    recordedEvents.push({ ts: Date.now(), type: mType, payload: m });
    if (recordedEvents.length > 2000) recordedEvents.splice(0, 500);
  }

  switch (mType) {
    case "ping":
      return sendJson(ws, "pong", { clientSentAt: m.clientSentAt ?? Date.now() });

    case "session.events.set_subscription.request":
      return sendJson(ws, "session.events.set_subscription.response", {
        requestId: reqId,
        subscriptionId: "ev-sub-1",
      });

    case "browser.host.register.request":
      return sendJson(ws, "browser.host.register.response", {
        requestId: reqId,
        subscriptionId: "bh-sub-1",
      });

    case "hosts.list.request":
      return sendJson(ws, "hosts.list.response", {
        requestId: reqId,
        hosts: [
          {
            serverId: "e2e-mock-server",
            hostname: "e2e-mock-host",
            online: true,
            url: `ws://127.0.0.1:${server.port}/ws`,
          },
          {
            serverId: "e2e-offline-peer",
            hostname: "offline-peer-host",
            online: false,
            url: "ws://127.0.0.1:1/ws",
          },
        ],
      });

    case "daemon.get_status.request":
      return sendJson(ws, "daemon.get_status.response", {
        requestId: reqId,
        status: {
          serverId: "e2e-mock-server",
          hostname: "e2e-mock-host",
          version: "0.24.0-e2e",
          uptimeSecs: 420,
          relay: { enabled: false, connected: false, url: null },
        },
      });

    case "get_daemon_config_request":
      return sendJson(ws, "get_daemon_config_response", {
        requestId: reqId,
        config: daemonConfig,
      });

    case "set_daemon_config_request":
      daemonConfig = { ...daemonConfig, ...((m.patch as Record<string, unknown>) ?? {}) };
      return sendJson(ws, "set_daemon_config_response", {
        requestId: reqId,
        config: daemonConfig,
      });

    case "get_providers_snapshot_request":
      return sendJson(ws, "get_providers_snapshot_response", {
        requestId: reqId,
        entries: providerSnapshot(),
      });

    case "provider.controls.list.request":
      return sendJson(ws, "provider.controls.list.response", {
        requestId: reqId,
        controls: providerControlsFor(String(m.provider ?? "claude")),
        options: { speed: "standard", plan: false },
      });

    case "project.list.request":
      return sendJson(ws, "project.list.response", {
        requestId: reqId,
        projects: [
          { projectId: "proj-alpha", projectDisplayName: "project-alpha", projectRootPath: project0 },
          { projectId: "proj-beta", projectDisplayName: "project-beta", projectRootPath: project1 },
        ],
      });

    case "fetch_workspaces_request":
      return sendJson(ws, "fetch_workspaces_response", {
        requestId: reqId,
        entries: [...workspaces.values()],
        emptyProjects: [],
        subscriptionId: "ws-sub-1",
        pageInfo: {},
      });

    case "workspace.create.request": {
      const id = `ws-created-${++tickSeq}`;
      const dir = String(m.directory ?? m.projectRootPath ?? project0);
      const name = String(m.name ?? m.title ?? `workspace-${tickSeq}`);
      const wsObj: MockWorkspace = {
        id,
        name,
        title: String(m.title ?? name),
        projectId: "proj-alpha",
        projectDisplayName: basename(dir) || "project-alpha",
        projectRootPath: dir,
        workspaceDirectory: dir,
        workspaceKind: "local",
        status: "running",
        pinnedAt: null,
        archivedAt: null,
        updatedAt: nowIso(),
      };
      workspaces.set(id, wsObj);
      sendJson(ws, "workspace.create.response", { requestId: reqId, workspace: wsObj });
      broadcastWorkspaceUpsert(wsObj);
      return;
    }

    case "workspace.title.set.request": {
      const wsObj = workspaces.get(String(m.workspaceId ?? ""));
      if (wsObj) {
        wsObj.title = String(m.title ?? wsObj.title ?? wsObj.name);
        broadcastWorkspaceUpsert(wsObj);
      }
      return sendJson(ws, "workspace.title.set.response", {
        requestId: reqId,
        accepted: true,
        workspace: wsObj ?? null,
      });
    }

    case "workspace.pin.set.request": {
      const wsObj = workspaces.get(String(m.workspaceId ?? ""));
      const pinned = Boolean(m.pinned);
      if (wsObj) {
        wsObj.pinnedAt = pinned ? nowIso() : null;
        broadcastWorkspaceUpsert(wsObj);
      }
      return sendJson(ws, "workspace.pin.set.response", {
        requestId: reqId,
        workspaceId: m.workspaceId,
        pinned,
        pinnedAt: wsObj?.pinnedAt ?? null,
      });
    }

    case "workspace.archive.inspect.request":
      return sendJson(ws, "workspace.archive.inspect.response", {
        requestId: reqId,
        workspaceId: m.workspaceId,
        warnings: [],
      });

    case "archive_workspace_request": {
      const id = String(m.workspaceId ?? "");
      const wsObj = workspaces.get(id);
      if (wsObj) {
        wsObj.archivedAt = nowIso();
        archivedWorkspaces.set(id, wsObj);
        workspaces.delete(id);
        broadcastJson("workspace_update", { kind: "remove", id });
      }
      return sendJson(ws, "archive_workspace_response", {
        requestId: reqId,
        workspaceId: id,
        accepted: true,
      });
    }

    case "workspace.archive.undo.request": {
      const id = String(m.workspaceId ?? "");
      const wsObj = archivedWorkspaces.get(id);
      if (wsObj) {
        wsObj.archivedAt = null;
        archivedWorkspaces.delete(id);
        workspaces.set(id, wsObj);
        broadcastWorkspaceUpsert(wsObj);
      }
      return sendJson(ws, "workspace.archive.undo.response", {
        requestId: reqId,
        workspaceId: id,
        restored: Boolean(wsObj),
      });
    }

    case "workspace.mark_unread.request":
    case "workspace.clear_attention.request":
      return sendJson(ws, mType.replace(".request", ".response"), { requestId: reqId, ok: true });

    case "fetch_agents_request":
      return sendJson(ws, "fetch_agents_response", {
        requestId: reqId,
        entries: [...agents.values()].filter((a) => !a.archivedAt).map(agentDirectoryEntry),
        subscriptionId: "ag-sub-1",
        pageInfo: {},
      });

    case "fetch_agent_request": {
      const a = agents.get(String(m.agentId ?? ""));
      return sendJson(ws, "fetch_agent_response", {
        requestId: reqId,
        agent: a ? agentSnapshot(a) : null,
        project: a ? agentDirectoryEntry(a).project : null,
      });
    }

    case "agent.create.request": {
      const id = `a-new-${++tickSeq}`;
      const wsId = String(m.workspaceId ?? "ws-0");
      const wsObj = workspaces.get(wsId) ?? workspaces.get("ws-0")!;
      const provider = String(m.provider ?? "claude");
      const agent: MockAgent = {
        id,
        title: String(m.title ?? `E2E Created Agent ${tickSeq}`),
        provider,
        model: String(m.model ?? (provider === "codex" ? "gpt-5.4" : "claude-sonnet-4-5")),
        modeId: String(m.modeId ?? "default"),
        thinkingOptionId: String(m.thinkingOptionId ?? "medium"),
        options: {},
        workspaceId: wsObj.id,
        cwd: String(m.cwd ?? wsObj.workspaceDirectory),
        status: "idle",
        requiresAttention: false,
        archivedAt: null,
        updatedAt: nowIso(),
        pendingPermissions: [],
      };
      agents.set(id, agent);
      timelines.set(id, []);
      sendJson(ws, "agent.create.response", {
        requestId: reqId,
        agent: agentSnapshot(agent),
      });
      broadcastAgentUpsert(agent);
      return;
    }

    case "update_agent_request": {
      const a = agents.get(String(m.agentId ?? ""));
      if (a && typeof m.title === "string") {
        a.title = m.title;
        broadcastAgentUpsert(a);
      }
      return sendJson(ws, "update_agent_response", { requestId: reqId, accepted: true });
    }

    case "archive_agent_request":
    case "delete_agent_request": {
      const id = String(m.agentId ?? "");
      agents.delete(id);
      broadcastJson(mType === "archive_agent_request" ? "agent_archived" : "agent_deleted", { agentId: id });
      return sendJson(ws, mType.replace("_request", "_response"), { requestId: reqId, accepted: true });
    }

    case "agent.provider.switch.request": {
      const a = agents.get(String(m.agentId ?? ""));
      if (a) {
        if (typeof m.provider === "string") a.provider = m.provider;
        if (typeof m.model === "string") a.model = m.model;
        if (typeof m.modeId === "string") a.modeId = m.modeId;
        if (typeof m.thinkingOptionId === "string") a.thinkingOptionId = m.thinkingOptionId;
        broadcastAgentUpsert(a);
      }
      return sendJson(ws, "agent.provider.switch.response", {
        requestId: reqId,
        accepted: true,
        agent: a ? agentSnapshot(a) : null,
      });
    }

    case "agent.config.apply.request":
    case "set_agent_model_request":
    case "set_agent_mode_request":
    case "set_agent_thinking_request":
    case "set_agent_feature_request": {
      const a = agents.get(String(m.agentId ?? ""));
      if (a) {
        const cfg = (m.config as Record<string, unknown> | undefined) ?? m;
        if (typeof cfg.model === "string" || typeof cfg.modelId === "string") {
          a.model = String(cfg.model ?? cfg.modelId);
        }
        if (typeof cfg.modeId === "string") a.modeId = cfg.modeId;
        if (typeof cfg.thinkingOptionId === "string") a.thinkingOptionId = cfg.thinkingOptionId;
        if (typeof m.key === "string") a.options[m.key] = m.value;
        if (cfg.options && typeof cfg.options === "object") {
          Object.assign(a.options, cfg.options as Record<string, unknown>);
        }
        broadcastAgentUpsert(a);
      }
      return sendJson(ws, mType.replace(".request", ".response").replace("_request", "_response"), {
        requestId: reqId,
        accepted: true,
        agent: a ? agentSnapshot(a) : null,
      });
    }

    case "agent.timeline.set_subscription.request":
      return sendJson(ws, "agent.timeline.set_subscription.response", {
        requestId: reqId,
        agentIds: m.agentIds ?? [],
        subscriptionId: `tl-sub-${reqId}`,
      });

    case "fetch_agent_timeline_request": {
      const agentId = String(m.agentId ?? "a0");
      const rows = timelines.get(agentId) ?? [];
      const maxSeq = rows.length ? rows[rows.length - 1].seq : 0;
      const minSeq = rows.length ? rows[0].seq : 0;
      return sendJson(ws, "fetch_agent_timeline_response", {
        requestId: reqId,
        agentId,
        direction: m.direction ?? "backward",
        projection: "projected",
        epoch: "e1",
        reset: false,
        staleCursor: false,
        gap: false,
        window: { minSeq, maxSeq, nextSeq: maxSeq + 1 },
        startCursor: rows.length ? { epoch: "e1", seq: minSeq } : null,
        endCursor: rows.length ? { epoch: "e1", seq: maxSeq } : null,
        hasOlder: false,
        hasNewer: false,
        entries: rows.map((r) => ({
          provider: agents.get(agentId)?.provider ?? "claude",
          item: r.item,
          timestamp: r.timestamp,
          seqStart: r.seq,
          seqEnd: r.seq,
          sourceSeqRanges: [],
          collapsed: [],
        })),
        error: null,
      });
    }

    case "send_agent_message_request": {
      const agentId = String(m.agentId ?? "a0");
      const text = String(m.text ?? "");
      const clientMessageId = typeof m.clientMessageId === "string" ? m.clientMessageId : undefined;
      const behavior = String(m.activeTurnBehavior ?? "queue");
      const a = agents.get(agentId);
      sendJson(ws, "send_agent_message_response", {
        requestId: reqId,
        accepted: true,
        committed: true,
        agentId,
        clientMessageId,
      });
      if (!a) return;

      if (a.status === "running" && behavior === "queue") {
        const q = steerQueues.get(agentId) ?? [];
        q.push({
          id: `q-${++tickSeq}`,
          text,
          held: false,
          editable: true,
          state: "queued",
        });
        steerQueues.set(agentId, q);
        broadcastJson("agent.queue.update", { agentId, items: q });
        return;
      }

      pushTimelineItem(agentId, {
        type: "user_message",
        text,
        clientMessageId,
      });

      a.status = "running";
      broadcastAgentUpsert(a);

      if (turnMode === "streaming_hold") {
        pushTimelineItem(agentId, {
          type: "assistant_message",
          messageId: `live-${++tickSeq}`,
          text: `Streaming in progress for: ${text}`,
        });
        return;
      }

      if (turnMode === "permission_turn") {
        const perm: MockPermission = {
          id: `perm-${++tickSeq}`,
          provider: a.provider,
          name: "Bash",
          kind: "shell",
          title: "Run diagnostic command",
          description: "Execute echo E2E_PERMISSION_CHECK",
          input: { command: "echo E2E_PERMISSION_CHECK" },
        };
        a.pendingPermissions.push(perm);
        a.requiresAttention = true;
        broadcastAgentUpsert(a);
        broadcastJson("agent_permission_request", { agentId, request: perm });
        return;
      }

      if (turnMode === "question_turn") {
        const qs = questionsByAgent.get(agentId) ?? [];
        qs.push({
          id: `ask-${++tickSeq}`,
          question: "Which verification target should run first? (Linux X11 / Linux Wayland / Windows 11)",
          answer: null,
        });
        questionsByAgent.set(agentId, qs);
        a.requiresAttention = true;
        broadcastAgentUpsert(a);
        return;
      }

      // Instant deterministic streaming reply
      setTimeout(() => {
        if (!agents.has(agentId)) return;
        pushTimelineItem(agentId, {
          type: "tool_call",
          callId: `tc-${++tickSeq}`,
          name: "Bash",
          status: "completed",
          detail: { type: "shell", command: "echo verified", output: "verified\n" },
        });
        pushTimelineItem(agentId, {
          type: "assistant_message",
          messageId: `asst-${++tickSeq}`,
          text: `Ack: **${text}**\n\n${richMarkdownReply}`,
        });
        a.status = "idle";
        broadcastAgentUpsert(a);
        broadcastJson("agent_stream", {
          agentId,
          timestamp: nowIso(),
          epoch: "e1",
          seq: ++seqCounter,
          event: { type: "turn_completed" },
        });
      }, 60);
      return;
    }

    case "cancel_agent_request": {
      const agentId = String(m.agentId ?? "");
      const a = agents.get(agentId);
      if (a) {
        a.status = "idle";
        broadcastAgentUpsert(a);
        broadcastJson("agent_stream", {
          agentId,
          timestamp: nowIso(),
          epoch: "e1",
          seq: ++seqCounter,
          event: { type: "turn_canceled" },
        });
      }
      return sendJson(ws, "cancel_agent_response", { requestId: reqId, accepted: true });
    }

    case "queue.list.request": {
      const agentId = String(m.agentId ?? "");
      return sendJson(ws, "queue.list.response", {
        requestId: reqId,
        agentId,
        items: steerQueues.get(agentId) ?? [],
      });
    }

    case "queue.edit.request": {
      const agentId = String(m.agentId ?? "");
      const messageId = String(m.messageId ?? "");
      const q = steerQueues.get(agentId) ?? [];
      const idx = q.findIndex((i) => i.id === messageId);
      if (idx >= 0) {
        if (typeof m.text === "string") {
          q[idx].text = m.text;
        }
        if ("beforeId" in m) {
          const [moved] = q.splice(idx, 1);
          const beforeId = m.beforeId as string | null;
          if (!beforeId) q.push(moved);
          else {
            const targetIdx = q.findIndex((i) => i.id === beforeId);
            if (targetIdx >= 0) q.splice(targetIdx, 0, moved);
            else q.push(moved);
          }
        }
      }
      return sendJson(ws, "queue.edit.response", { requestId: reqId, agentId, items: q });
    }

    case "queue.delete.request": {
      const agentId = String(m.agentId ?? "");
      const messageId = String(m.messageId ?? "");
      const q = (steerQueues.get(agentId) ?? []).filter((i) => i.id !== messageId);
      steerQueues.set(agentId, q);
      return sendJson(ws, "queue.delete.response", { requestId: reqId, agentId, items: q });
    }

    case "agent_permission_response": {
      const agentId = String(m.agentId ?? "");
      const permId = String(m.requestId ?? m.permissionRequestId ?? "");
      resolvedPermissions.push({ agentId, requestId: permId, decision: m.response ?? m });
      const a = agents.get(agentId);
      if (a) {
        a.pendingPermissions = a.pendingPermissions.filter((p) => p.id !== permId);
        a.requiresAttention = a.pendingPermissions.length > 0;
        a.status = "idle";
        broadcastAgentUpsert(a);
        broadcastJson("agent_permission_resolved", { agentId, requestId: permId });
      }
      return sendJson(ws, "agent_permission_response_ack", { requestId: reqId, accepted: true });
    }

    case "agent.questions.list.request": {
      const agentId = String(m.agentId ?? "");
      return sendJson(ws, "agent.questions.list.response", {
        requestId: reqId,
        items: questionsByAgent.get(agentId) ?? [],
      });
    }

    case "agent.questions.answer.request": {
      const agentId = String(m.agentId ?? "");
      const questionId = String(m.questionId ?? "");
      const answer = String(m.answer ?? "");
      answeredQuestions.push({ agentId, questionId, answer });
      const qs = questionsByAgent.get(agentId) ?? [];
      for (const q of qs) {
        if (q.id === questionId) q.answer = answer;
      }
      const a = agents.get(agentId);
      if (a) {
        a.requiresAttention = false;
        a.status = "idle";
        broadcastAgentUpsert(a);
      }
      return sendJson(ws, "agent.questions.answer.response", { requestId: reqId, ok: true });
    }

    case "list_commands_request":
      return sendJson(ws, "list_commands_response", {
        requestId: reqId,
        commands: [
          { name: "clear", description: "Clear current conversation context" },
          { name: "compact", description: "Compact conversation history" },
          { name: "review", description: "Review workspace changes" },
          { name: "alias", description: "Manage prompt aliases" },
        ],
      });

    case "agent.timeline.search.request": {
      const agentId = String(m.agentId ?? "");
      const q = String(m.query ?? "").toLowerCase();
      const rows = timelines.get(agentId) ?? [];
      const matches = rows
        .filter((r) => JSON.stringify(r.item).toLowerCase().includes(q))
        .map((r) => ({ seq: r.seq, count: 1 }));
      return sendJson(ws, "agent.timeline.search.response", {
        requestId: reqId,
        available: true,
        matches,
      });
    }

    case "search.transcripts.query.request": {
      const q = String(m.query ?? "").toLowerCase();
      const hits: Array<Record<string, unknown>> = [];
      for (const [agentId, rows] of timelines.entries()) {
        const a = agents.get(agentId);
        for (const r of rows) {
          const text = String((r.item as Record<string, unknown>).text ?? "");
          if (q && text.toLowerCase().includes(q)) {
            hits.push({
              agentId,
              agentTitle: a?.title ?? agentId,
              workspaceId: a?.workspaceId ?? "ws-0",
              seq: r.seq,
              snippet: text.slice(0, 140),
              timestamp: r.timestamp,
            });
          }
        }
      }
      return sendJson(ws, "search.transcripts.query.response", {
        requestId: reqId,
        available: true,
        hits,
        results: hits,
      });
    }

    case "file_explorer_request": {
      const cwd = String(m.cwd ?? project0);
      const mode = String(m.mode ?? "list");
      const rel = String(m.path ?? "");
      if (mode === "file" || mode === "read") {
        const full = resolve(cwd, rel);
        try {
          const buf = readFileSync(full);
          const isPng = rel.toLowerCase().endsWith(".png");
          return sendJson(ws, "file_explorer_response", {
            requestId: reqId,
            mode: "file",
            cwd,
            path: rel,
            file: {
              path: rel,
              content: isPng ? buf.toString("base64") : buf.toString("utf8"),
              encoding: isPng ? "base64" : "utf-8",
              mimeType: isPng ? "image/png" : "text/plain",
              size: buf.length,
            },
          });
        } catch (err) {
          return sendJson(ws, "file_explorer_response", {
            requestId: reqId,
            mode: "file",
            cwd,
            path: rel,
            error: String(err),
          });
        }
      }
      return sendJson(ws, "file_explorer_response", {
        requestId: reqId,
        mode: "list",
        cwd,
        path: rel,
        directory: {
          path: rel,
          entries: listDirectoryEntries(cwd, rel),
        },
      });
    }

    case "checkout_status_request": {
      const cwd = String(m.cwd ?? project0);
      return sendJson(ws, "checkout_status_response", {
        requestId: reqId,
        cwd,
        isGit: true,
        branch: "main",
        ahead: 0,
        behind: 0,
        stagedCount: 1,
        unstagedCount: 1,
        untrackedCount: 0,
      });
    }

    case "list_terminals_request":
    case "watch_terminals_request": {
      const cwd = typeof m.cwd === "string" ? m.cwd : project0;
      const list = [...terminals.values()].map((t) => ({
        id: t.id,
        name: t.name,
        title: t.title,
        cwd: t.cwd,
        workspaceId: t.workspaceId,
      }));
      return sendJson(ws, "list_terminals_response", {
        requestId: reqId,
        cwd,
        terminals: list,
        subscriptionId: "term-watch-1",
      });
    }

    case "create_terminal_request": {
      const id = `term-${++tickSeq}`;
      const slot = terminalSlotCounter++;
      const cwd = String(m.cwd ?? project0);
      const workspaceId = typeof m.workspaceId === "string" ? m.workspaceId : "ws-0";
      const term: MockTerminal = {
        id,
        name: `shell-${tickSeq}`,
        title: `shell-${tickSeq}`,
        cwd,
        workspaceId,
        slot,
        subscriptionId: null,
        proc: null,
        outputLog: "",
        inputLog: "",
      };
      terminals.set(id, term);
      spawnShellForTerminal(term);
      const info = { id: term.id, name: term.name, title: term.title, cwd: term.cwd, workspaceId: term.workspaceId };
      sendJson(ws, "create_terminal_response", { requestId: reqId, terminal: info });
      broadcastJson("terminals_changed", {
        cwd,
        terminals: [...terminals.values()].map((t) => ({
          id: t.id,
          name: t.name,
          title: t.title,
          cwd: t.cwd,
          workspaceId: t.workspaceId,
        })),
      });
      return;
    }

    case "subscribe_terminal_request": {
      const id = String(m.terminalId ?? "");
      const term = terminals.get(id);
      if (!term) {
        return sendJson(ws, "subscribe_terminal_response", {
          requestId: reqId,
          error: "terminal not found",
        });
      }
      term.subscriptionId = `tsub-${reqId}`;
      sendJson(ws, "subscribe_terminal_response", {
        requestId: reqId,
        subscriptionId: term.subscriptionId,
        slot: term.slot,
        resumed: false,
        streamEpoch: "te1",
        streamOffset: 0,
      });
      // Emit ReplayBegin -> ReplayData -> ReplayEnd so TerminalDock becomes ready immediately
      const geo = new TextEncoder().encode(
        JSON.stringify({ rows: Number(m.rows ?? 24), cols: Number(m.cols ?? 80), streamEpoch: "te1", streamOffset: 0, preambleBytes: 0 }),
      );
      ws.sendBinary(encodeTerminalFrame(0x06, term.slot, geo));
      const banner = new TextEncoder().encode(`Hexu E2E Terminal Ready (${term.id})\r\n`);
      ws.sendBinary(encodeTerminalFrame(0x07, term.slot, banner));
      ws.sendBinary(encodeTerminalFrame(0x08, term.slot, new Uint8Array(0)));
      return;
    }

    case "terminal_input": {
      const id = String(m.terminalId ?? "");
      const nested = m.message as Record<string, unknown> | undefined;
      const data = String(nested?.data ?? m.data ?? "");
      const term = terminals.get(id);
      if (term) {
        term.inputLog += data;
      }
      if (term?.proc?.stdin && typeof term.proc.stdin !== "number" && data.length > 0) {
        // Echo typed printable characters and normalize CR -> LF for pipe-attached shells
        const normalized = data.replace(/\r/g, "\n");
        term.proc.stdin.write(new TextEncoder().encode(normalized));
        term.proc.stdin.flush();
      }
      return;
    }

    case "kill_terminal_request": {
      const id = String(m.terminalId ?? "");
      const term = terminals.get(id);
      if (term) {
        try {
          term.proc?.kill();
        } catch {}
        terminals.delete(id);
      }
      return sendJson(ws, "kill_terminal_response", { requestId: reqId, terminalId: id, success: true });
    }

    case "plugin.list.request":
      return sendJson(ws, "plugin.list.response", { requestId: reqId, plugins });

    case "plugin.catalog.get.request":
      return sendJson(ws, "plugin.catalog.get.response", { requestId: reqId, plugins: [] });

    case "plugin.logs.get.request":
      return sendJson(ws, "plugin.logs.get.response", {
        requestId: reqId,
        pluginId: m.pluginId ?? "manager",
        entries: [{ timestamp: nowIso(), level: "info", message: "Plugin initialized cleanly" }],
      });

    case "plugin.enable.request": {
      const p = plugins.find((x) => x.id === m.pluginId);
      if (p) {
        p.enabled = true;
        p.status = "running";
      }
      return sendJson(ws, "plugin.enable.response", { requestId: reqId, ok: true });
    }

    case "plugin.disable.request": {
      const p = plugins.find((x) => x.id === m.pluginId);
      if (p) {
        p.enabled = false;
        p.status = "disabled";
      }
      return sendJson(ws, "plugin.disable.response", { requestId: reqId, ok: true });
    }

    case "plugin.reload.request":
      return sendJson(ws, "plugin.reload.response", { requestId: reqId, ok: true });

    case "plugin.storage.manage.request": {
      const pluginId = String(m.pluginId ?? "alias");
      const action = String(m.action ?? "list");
      const store = pluginStorageFiles.get(pluginId) ?? new Map<string, string>();
      pluginStorageFiles.set(pluginId, store);
      if (action === "write" && typeof m.path === "string" && typeof m.content === "string") {
        store.set(m.path, m.content);
      } else if (action === "delete" && typeof m.path === "string") {
        store.delete(m.path);
      }
      const files = [...store.entries()].map(([path, content]) => ({
        path,
        size: content.length,
        modifiedAt: nowIso(),
      }));
      return sendJson(ws, "plugin.storage.manage.response", {
        requestId: reqId,
        pluginId,
        ok: true,
        files,
        content: typeof m.path === "string" ? store.get(m.path) ?? null : null,
      });
    }

    case "plugin.rpc.invoke.request": {
      const pluginId = String(m.pluginId ?? "");
      const method = String(m.method ?? "");
      const input = (m.input as Record<string, unknown>) ?? {};
      let output: unknown = { ok: true };
      if (pluginId === "alias" || pluginId === "paseo-alias") {
        if (method === "settings.aliases.read") {
          output = {
            revision: `rev-${tickSeq}`,
            values: { aliases: Object.fromEntries(aliasesMap) },
          };
        } else if (method === "settings.aliases.write") {
          const vals = (input.values as Record<string, unknown>) ?? input;
          const next = (vals.aliases as Record<string, string>) ?? {};
          aliasesMap.clear();
          for (const [k, v] of Object.entries(next)) aliasesMap.set(k, String(v));
          output = {
            revision: `rev-${++tickSeq}`,
            values: { aliases: Object.fromEntries(aliasesMap) },
          };
        }
      } else if (pluginId === "subscriptions" || pluginId === "paseo-subscriptions") {
        if (method === "subscriptions.state") {
          output = {
            accounts: subscriptionAccounts,
            agents: [{ agentId: "a0", family: "claude", accountId: "acct-claude-primary" }],
            providers: { claude: "claude", codex: "codex" },
            showComposerPill: true,
            autoSwitch: false,
            warnings: [],
            logins: [],
          };
        } else if (method === "subscriptions.switch" && typeof input.accountId === "string") {
          for (const acct of subscriptionAccounts) {
            if (acct.family === "claude") acct.active = acct.id === input.accountId;
          }
          output = { ok: true, accounts: subscriptionAccounts };
        }
      } else if (pluginId === "manager" || pluginId === "paseo-manager") {
        if (method === "manager.status" || method === "manager.ensure") {
          output = {
            name: managerName,
            agentId: "a0",
            workspaceId: "ws-0",
            pinned: false,
            provider: "claude",
            model: "claude-sonnet-4-5",
            memoryCount: managerMemories.length,
            memoryRevision: tickSeq,
            created: false,
          };
        } else if (method === "manager.memory.list") {
          output = { entries: managerMemories, totalCount: managerMemories.length };
        } else if (method === "manager.memory.remember") {
          const entry = {
            key: String(input.key ?? `note_${++tickSeq}`),
            value: String(input.value ?? ""),
            category: String(input.category ?? "note"),
            tags: Array.isArray(input.tags) ? input.tags.map(String) : [],
            createdAt: nowIso(),
            updatedAt: nowIso(),
          };
          const idx = managerMemories.findIndex((e) => e.key === entry.key);
          if (idx >= 0) managerMemories[idx] = entry;
          else managerMemories.push(entry);
          output = { entry, totalCount: managerMemories.length };
        } else if (method === "manager.memory.forget") {
          const key = String(input.key ?? "");
          const before = managerMemories.length;
          const idx = managerMemories.findIndex((e) => e.key === key);
          if (idx >= 0) managerMemories.splice(idx, 1);
          output = { removed: managerMemories.length < before, key, totalCount: managerMemories.length };
        } else if (method === "manager.set_name") {
          managerName = String(input.name ?? "Manager");
          output = { name: managerName };
        }
      } else if (pluginId === "sortie") {
        output = { sessions: [], available: true };
      }
      return sendJson(ws, "plugin.rpc.invoke.response", {
        requestId: reqId,
        pluginId,
        method,
        output,
      });
    }

    case "schedule/list/request":
      return sendJson(ws, "schedule/list/response", { requestId: reqId, schedules: [] });

    case "lan.discovery.list.request":
      return sendJson(ws, "lan.discovery.list.response", { requestId: reqId, enabled: false, peers: [] });

    case "lan.pairing.pending.list.request":
      return sendJson(ws, "lan.pairing.pending.list.response", { requestId: reqId, pending: [] });

    case "daemon.get_pairing_offer.request":
      return sendJson(ws, "daemon.get_pairing_offer.response", {
        requestId: reqId,
        offer: {
          url: `ws://127.0.0.1:${server.port}/ws?token=e2e-pairing-token`,
          pin: "482913",
          expiresAt: new Date(Date.now() + 300_000).toISOString(),
        },
      });

    case "resources.snapshot.request":
      return sendJson(ws, "resources.snapshot.response", {
        requestId: reqId,
        cpuPercent: 12.5,
        memoryUsedBytes: 2_400_000_000,
        memoryTotalBytes: 8_000_000_000,
        processes: [],
      });

    case "agent.provider_subagents.list.request":
      return sendJson(ws, "agent.provider_subagents.list.response", {
        requestId: reqId,
        parentAgentId: m.parentAgentId,
        subagents: [],
      });

    case "agent.background_work.list.request":
      return sendJson(ws, "agent.background_work.list.response", {
        requestId: reqId,
        agentId: m.agentId,
        items: [
          {
            id: "bg-job-1",
            kind: "shell",
            label: "Watching fixture tests",
            status: "running",
            startedAt: isoAt(50),
          },
        ],
      });

    case "agent.fork_context.request":
      return sendJson(ws, "agent.fork_context.response", {
        requestId: reqId,
        ok: true,
      });

    case "file.upload.request":
      return sendJson(ws, "file.upload.response", {
        requestId: reqId,
        accepted: true,
        path: join(opts.root, "uploaded-e2e.png"),
      });

    case "diff.subscribe.request": {
      const slot = 7;
      const subId = `diff-sub-${reqId}`;
      sendJson(ws, "diff.subscribe.response", {
        requestId: reqId,
        subscriptionId: subId,
        slot,
      });
      sendFixtureDiffStream(ws, slot, 1);
      return;
    }

    default:
      // Safely acknowledge unknown/optional requests so UI never stalls waiting
      if (mType.endsWith(".request")) {
        return sendJson(ws, mType.replace(".request", ".response"), { requestId: reqId, ok: true });
      }
      if (mType.endsWith("_request")) {
        return sendJson(ws, mType.replace("_request", "_response"), { requestId: reqId, ok: true });
      }
  }
}

async function handleControlHttp(req: Request, url: URL): Promise<Response> {
  const path = url.pathname;
  const jsonResp = (data: unknown, status = 200) =>
    new Response(JSON.stringify(data), {
      status,
      headers: { "content-type": "application/json" },
    });

  if (req.method === "GET" && path === "/__control/health") {
    return jsonResp({ ok: true, port: server.port, clients: activeWs.size, root: opts.root });
  }
  if (req.method === "GET" && path === "/__control/events") {
    return jsonResp({ events: recordedEvents });
  }
  if (req.method === "POST" && path === "/__control/clear_events") {
    recordedEvents.length = 0;
    return jsonResp({ ok: true });
  }
  if (req.method === "GET" && path === "/__control/state") {
    return jsonResp({
      workspaces: [...workspaces.values()],
      archivedWorkspaces: [...archivedWorkspaces.values()],
      agents: [...agents.values()],
      resolvedPermissions,
      answeredQuestions,
      steerQueues: Object.fromEntries(steerQueues),
      plugins,
      aliases: Object.fromEntries(aliasesMap),
      terminals: [...terminals.values()].map((t) => ({ id: t.id, cwd: t.cwd, outputLen: t.outputLog.length, inputLog: t.inputLog })),
      turnMode,
      clients: activeWs.size,
    });
  }

  const body = (await req.json().catch(() => ({}))) as Record<string, unknown>;

  if (req.method === "POST" && path === "/__control/set_turn_mode") {
    const mode = String(body.mode ?? "instant");
    if (mode === "instant" || mode === "streaming_hold" || mode === "permission_turn" || mode === "question_turn") {
      turnMode = mode;
      return jsonResp({ ok: true, turnMode });
    }
    return jsonResp({ ok: false, error: "invalid mode" }, 400);
  }

  if (req.method === "POST" && path === "/__control/inject_permission") {
    const agentId = String(body.agentId ?? "a0");
    const a = agents.get(agentId);
    if (!a) return jsonResp({ ok: false, error: "unknown agent" }, 404);
    const perm: MockPermission = {
      id: String(body.requestId ?? `perm-${++tickSeq}`),
      provider: a.provider,
      name: String(body.name ?? "Bash"),
      kind: String(body.kind ?? "shell"),
      title: String(body.title ?? "Approve E2E tool execution"),
      description: String(body.description ?? "Run command echo HEXU_PERM_TEST"),
      input: (body.input as Record<string, unknown>) ?? { command: "echo HEXU_PERM_TEST" },
    };
    a.pendingPermissions.push(perm);
    a.requiresAttention = true;
    broadcastAgentUpsert(a);
    broadcastJson("agent_permission_request", { agentId, request: perm });
    return jsonResp({ ok: true, requestId: perm.id });
  }

  if (req.method === "POST" && path === "/__control/inject_question") {
    const agentId = String(body.agentId ?? "a0");
    const a = agents.get(agentId);
    if (!a) return jsonResp({ ok: false, error: "unknown agent" }, 404);
    const q: MockQuestion = {
      id: String(body.questionId ?? `q-ask-${++tickSeq}`),
      question: String(body.question ?? "Select target platform for E2E verification?"),
      answer: null,
    };
    const list = questionsByAgent.get(agentId) ?? [];
    list.push(q);
    questionsByAgent.set(agentId, list);
    a.requiresAttention = true;
    broadcastAgentUpsert(a);
    return jsonResp({ ok: true, questionId: q.id });
  }

  if (req.method === "POST" && path === "/__control/inject_attention") {
    const agentId = String(body.agentId ?? "a1");
    const a = agents.get(agentId);
    if (!a) return jsonResp({ ok: false, error: "unknown agent" }, 404);
    a.requiresAttention = true;
    broadcastAgentUpsert(a);
    broadcastJson("agent_attention_required", {
      agentId,
      reason: "finished",
      shouldNotify: true,
      title: a.title,
      preview: String(body.preview ?? "Agent completed task and needs review"),
    });
    return jsonResp({ ok: true });
  }

  if (req.method === "POST" && path === "/__control/finish_turn") {
    const agentId = String(body.agentId ?? "a0");
    const a = agents.get(agentId);
    if (a) {
      a.status = "idle";
      broadcastAgentUpsert(a);
      broadcastJson("agent_stream", {
        agentId,
        timestamp: nowIso(),
        epoch: "e1",
        seq: ++seqCounter,
        event: { type: "turn_completed" },
      });
    }
    return jsonResp({ ok: true });
  }

  if (req.method === "POST" && path === "/__control/disconnect_clients") {
    for (const sock of [...activeWs]) {
      try {
        sock.close(1012, "Simulated daemon restart");
      } catch {}
    }
    activeWs.clear();
    return jsonResp({ ok: true });
  }

  return jsonResp({ ok: false, error: "unknown control path" }, 404);
}

const server = Bun.serve({
  port: opts.port,
  hostname: "127.0.0.1",
  fetch(req, srv) {
    const url = new URL(req.url);
    if (url.pathname.startsWith("/__control/")) {
      return handleControlHttp(req, url);
    }
    if (srv.upgrade(req)) return undefined;
    return new Response("hexu-ui e2e mock daemon");
  },
  websocket: {
    open(ws) {
      activeWs.add(ws);
    },
    close(ws) {
      activeWs.delete(ws);
    },
    message(ws, raw) {
      handleMessage(ws, String(raw));
    },
  },
});

if (opts.portFile) {
  writeFileSync(opts.portFile, String(server.port));
}
console.log(JSON.stringify({ port: server.port, url: `ws://127.0.0.1:${server.port}/ws`, root: opts.root }));
