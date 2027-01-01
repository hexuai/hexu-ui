// Stand-in daemon with invented agents, at the size of a busy setup. Prints its port.
const N = Number(process.env.AGENTS ?? 320),
  RUNNING = Number(process.env.RUNNING ?? 24),
  ROWS = Number(process.env.ROWS ?? 300),
  ROOT = process.env.ROOT ?? "/home/dev";
const T0 = Date.UTC(2026, 11, 28, 12);
const at = (s: number) => new Date(T0 + s * 1000).toISOString();
const agents = Array.from({ length: N }, (_, i) => ({
  id: `a${i}`,
  title: `Task ${(i * 31) % 977}: tidy up part ${i} of the export`,
  project: `project-${i % 20}`,
  ws: `ws-${i % 60}`,
  status: i < RUNNING ? "running" : "idle",
}));
const cwd = (a: { project: string }) => `${ROOT}/${a.project}`;
const entry = (a: (typeof agents)[number], n = 0) => ({
  agent: {
    id: a.id,
    provider: ["claude", "codex", "opencode"][Number(a.id.slice(1)) % 3],
    model: "claude-opus-5-6",
    cwd: cwd(a),
    workspaceId: a.ws,
    createdAt: at(0),
    updatedAt: at(Number(a.id.slice(1)) * 60 + n),
    status: a.status,
    title: a.title,
    labels: {},
    archivedAt: null,
    requiresAttention: false,
    pendingPermissions: [],
    lastUsage: {
      inputTokens: 27012,
      outputTokens: 1988,
      contextWindowMaxTokens: 200000,
      contextWindowUsedTokens: 90000,
    },
  },
  project: { projectKey: a.project, projectName: a.project },
});
const code =
  "```rust\npub fn total(rows: &[Row]) -> u64 {\n    rows.iter().map(|row| row.cells.len() as u64).sum()\n}\n```";
const row = (i: number) => {
  const turn = Math.floor(i / 6);
  if (i % 6 === 0)
    return {
      type: "user_message",
      text: `Turn ${turn}: users are logged out after a refresh. Find out why and fix it.`,
    };
  if (i % 6 === 5)
    return {
      type: "assistant_message",
      messageId: `m${turn}`,
      text: `### Turn ${turn}\n\nThe refresh token is **stored twice**, and the second write wins with an expired one. I moved the write into \`session.rs\`.\n\n- Two callers used the old signature\n- The query uses the index and takes 4 ms instead of 310\n\n${code}\n\nThe tests pass now.`,
    };
  if (i % 6 === 3)
    return {
      type: "tool_call",
      callId: `c${i}`,
      name: "Edit",
      status: "completed",
      detail: {
        type: "edit",
        filePath: "src/session.rs",
        unifiedDiff: `--- a\n+++ b\n@@ -1,2 +1,3 @@\n-let old = 1;\n+let new = 2;\n+let fast = true;\n`,
      },
    };
  return {
    type: "tool_call",
    callId: `c${i}`,
    name: i % 2 ? "Bash" : "Read",
    status: "completed",
    detail:
      i % 2
        ? { type: "shell", command: `cargo test session_${i}`, output: "ok\n" }
        : { type: "read", filePath: `src/part_${i}.rs` },
  };
};
const rows = Array.from({ length: ROWS }, (_, i) => row(i));
let seq = ROWS;
const subscribed = new Set<string>();
const server = Bun.serve({
  port: Number(process.env.PORT ?? 0),
  hostname: "127.0.0.1",
  fetch(req, srv) {
    return srv.upgrade(req) ? undefined : new Response("demo");
  },
  websocket: {
    open(ws) {
      ws.subscribe("all");
    },
    message(ws, raw) {
      const msg = JSON.parse(String(raw));
      const send = (type: string, payload: unknown) => {
        ws.send(JSON.stringify({ type: "session", message: { type, payload } }));
      };
      if (msg.type === "hello")
        return send("status", {
          status: "server_info",
          serverId: "demo",
          hostname: "demo-host",
          version: "0.22.4",
          features: {},
        });
      const m = msg.message ?? {};
      if (m.type === "fetch_agents_request")
        return send("fetch_agents_response", {
          requestId: m.requestId,
          entries: agents.map((a) => entry(a)),
          subscriptionId: "s1",
          pageInfo: {},
        });
      if (m.type === "fetch_workspaces_request")
        return send("fetch_workspaces_response", {
          requestId: m.requestId,
          entries: Array.from({ length: 60 }, (_, i) => ({
            id: `ws-${i}`,
            name: `branch-${i}`,
            projectId: `project-${i % 20}`,
            projectDisplayName: `project-${i % 20}`,
            projectRootPath: `${ROOT}/project-${i % 20}`,
            workspaceDirectory: `${ROOT}/project-${i % 20}`,
            workspaceKind: i < 20 ? "local" : "worktree",
            status: "running",
            updatedAt: at(i),
          })),
          subscriptionId: "s2",
          pageInfo: {},
        });
      if (m.type === "agent.timeline.set_subscription.request") {
        subscribed.clear();
        for (const id of m.agentIds) subscribed.add(id);
        return send("agent.timeline.set_subscription.response", {
          requestId: m.requestId,
          agentIds: m.agentIds,
          subscriptionId: `t${m.requestId}`,
        });
      }
      if (m.type === "fetch_agent_timeline_request")
        return send("fetch_agent_timeline_response", {
          requestId: m.requestId,
          agentId: m.agentId,
          direction: m.direction,
          projection: "projected",
          epoch: "e",
          reset: false,
          staleCursor: false,
          gap: false,
          window: { minSeq: 1, maxSeq: ROWS, nextSeq: ROWS + 1 },
          startCursor: { epoch: "e", seq: 1 },
          endCursor: { epoch: "e", seq: ROWS },
          hasOlder: false,
          hasNewer: false,
          entries: rows.map((item, i) => ({
            provider: "claude",
            item,
            timestamp: at(i * 7),
            seqStart: i + 1,
            seqEnd: i + 1,
            sourceSeqRanges: [],
            collapsed: [],
          })),
          error: null,
        });
    },
  },
});
const publish = (type: string, payload: unknown) =>
  server.publish("all", JSON.stringify({ type: "session", message: { type, payload } }));
const stream = (id: string, item: unknown) =>
  publish("agent_stream", {
    agentId: id,
    timestamp: at(9999),
    epoch: "e",
    seq: ++seq,
    event: { type: "timeline", item },
  });
// PACE=0 is quiet. Otherwise the shown agent writes a few words and other agents change, every so many ms.
const pace = Number(process.env.PACE ?? 0);
let n = 0;
if (pace)
  setInterval(() => {
    n++;
    if (subscribed.has("a0"))
      stream("a0", {
        type: "assistant_message",
        messageId: `live${Math.floor(n / 80)}`,
        text: "a few more words ",
      });
    if (n % 5 === 0) publish("agent_update", { kind: "upsert", ...entry(agents[n % RUNNING]!, n) });
  }, pace);
console.log(server.port);
