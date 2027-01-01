#!/usr/bin/env bun
// Compares the TypeScript codec of the TP wire format with the Rust one of hexu-ui.
//
//   bun scripts/tp-wire-fixture.ts write <folder>   what a daemon sends, as tp1.bin and tp3.bin
//   bun scripts/tp-wire-fixture.ts read <folder>    checks tp1-c2s.bin and tp3-c2s.bin from hexu-ui
//
// `cargo test` reads the first two files from `native/hexu-ui/testdata`: write them again when the
// format changes. `make hexu-ui-wire-check` compares both directions with the hexu-paseo checkout.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const root = path.resolve(import.meta.dir, "..");
const paseoDir = path.resolve(process.env.HEXU_PASEO_DIR || path.join(root, "../hexu-paseo"));
const {
  TP3_STATIC_DICT,
  TurbopaseoOutboundCoalescer,
  TurbopaseoServerSession,
} = await import(pathToFileURL(path.join(paseoDir, "packages/protocol/src/turbopaseo.ts")).href);
const { createNodeTpDeflateCodec } = await import(
  pathToFileURL(path.join(paseoDir, "packages/protocol/src/turbopaseo-node.ts")).href
);

type Json = Record<string, unknown>;

const START = Date.UTC(2026, 11, 28, 20);
const at = (ms: number): string => new Date(START + ms).toISOString();
const session = (type: string, payload: Json): Json => ({ type: "session", message: { type, payload } });

const agent = (i: number, tick: number): Json => ({
  id: `agent-${i}`,
  provider: i % 2 ? "codex" : "claude",
  cwd: `/home/user/project-${i % 3}`,
  workspaceId: `ws-${i % 4}`,
  model: "model-a",
  title: `Größe prüfen ${i} 🦀`,
  status: (i + tick) % 3 ? "running" : "idle",
  createdAt: at(0),
  updatedAt: at(1000 + tick * 137),
  lastUsage: { inputTokens: 1000 + tick, outputTokens: 10 * tick + i },
});

const workspace = (i: number, tick: number): Json => ({
  id: `ws-${i}`,
  projectId: `project-${i % 3}`,
  projectDisplayName: `project-${i % 3}`,
  projectRootPath: `/home/user/project-${i % 3}`,
  workspaceDirectory: `/home/user/project-${i % 3}`,
  projectKind: "git",
  workspaceKind: "local_checkout",
  name: `main-${i}`,
  status: tick % 2 ? "running" : "done",
  activityAt: at(2000 + tick * 211),
  updatedAt: at(2000 + tick * 211),
  diffStat: { additions: tick, deletions: i },
});

const page = Array.from({ length: 60 }, (_, i) => ({
  provider: "claude",
  item: i % 2
    ? { type: "assistant_message", messageId: `m-${i}`, text: `Step ${i}: read the file, then run the tests.` }
    : { type: "user_message", messageId: `u-${i}`, text: `Question ${i}` },
  timestamp: at(i * 1000),
  seqStart: i + 1,
  seqEnd: i + 1,
}));

/** The tests take the first five messages as the start of a connection. */
const bootstrap: Json[] = [
  session("fetch_workspaces_response", {
    requestId: "workspaces-1",
    entries: Array.from({ length: 12 }, (_, i) => workspace(i, 0)),
    emptyProjects: [],
  }),
  session("fetch_agents_response", {
    requestId: "agents-1",
    entries: Array.from({ length: 40 }, (_, i) => ({ agent: agent(i, 0) })),
  }),
  session("project.list.response", {
    requestId: "projects-1",
    projects: Array.from({ length: 3 }, (_, i) => ({
      projectId: `project-${i}`,
      projectDisplayName: `project-${i}`,
      projectRootPath: `/home/user/project-${i}`,
      projectKind: "git",
    })),
  }),
  session("fetch_agent_timeline_response", {
    requestId: "tl-1",
    agentId: "agent-0",
    direction: "tail",
    epoch: "ep-1",
    entries: page,
    startCursor: { epoch: "ep-1", seq: 1 },
    endCursor: { epoch: "ep-1", seq: 60 },
    hasOlder: true,
    hasNewer: false,
    error: null,
  }),
  session("file_explorer_response", {
    requestId: "fsc-1",
    cwd: "/home/user/project-0",
    path: "src/main.rs",
    mode: "file",
    file: {
      path: "src/main.rs",
      kind: "text",
      encoding: "utf-8",
      // The whole dictionary, so that any difference between the two copies changes this text.
      content: [
        new TextDecoder().decode(TP3_STATIC_DICT),
        ...Array.from({ length: 700 }, (_, i) => `let value_${i} = ${i * 7919};`),
      ].join("\n"),
      size: 5000,
      modifiedAt: at(0),
    },
    directory: null,
    error: null,
  }),
];

const text = (seq: number): Json =>
  session("agent_stream", {
    agentId: `agent-${(seq >> 3) % 2}`,
    epoch: "ep-1",
    seq: 100 + seq,
    timestamp: at(60_000 + seq * 17),
    event: {
      type: "timeline",
      provider: "claude",
      item: { type: "assistant_message", messageId: `m-${(seq >> 3) % 2}`, text: `word${seq} ` },
    },
  });
const agentUpdate = (i: number, tick: number): Json =>
  session("agent_update", { kind: "upsert", agent: agent(i % 40, tick) });
const workspaceUpdate = (i: number, tick: number): Json =>
  session("workspace_update", { kind: "upsert", workspace: workspace(i % 12, tick) });
const pong = (i: number): Json =>
  session("pong", {
    requestId: `ping-${i}`,
    clientSentAt: START + i * 1000,
    serverReceivedAt: START + i * 1000 + 1,
    serverSentAt: START + i * 1000 + 2,
  });
const times = (n: number, message: (i: number) => Json): Json[] => Array.from({ length: n }, (_, i) => message(i));

/** The messages between two frames of a busy daemon. */
const burst = (tick: number): Json[] => [
  ...times(8, (i) => text(tick * 8 + i)),
  ...times(3, (i) => agentUpdate(tick + i, tick + 1)),
  ...times(3, (i) => workspaceUpdate(tick + i, tick + 1)),
  pong(tick + 1),
];

const terminalOutput = (slot: number, text: string): Uint8Array =>
  Buffer.concat([Buffer.from([0x01, slot]), Buffer.from(text)]);

const counted = (bytes: Uint8Array): Buffer => {
  const length = Buffer.alloc(4);
  length.writeUInt32LE(bytes.byteLength);
  return Buffer.concat([length, bytes]);
};
const count = (n: number): Buffer => {
  const bytes = Buffer.alloc(4);
  bytes.writeUInt32LE(n);
  return bytes;
};

function write(folder: string): void {
  const json = (message: Json): Uint8Array => Buffer.from(JSON.stringify(message));

  const tp1 = new TurbopaseoServerSession(createNodeTpDeflateCodec(), 1);
  // The Rust test measures each kind by its place in this list.
  const messages = [
    ...bootstrap,
    ...times(200, text),
    ...times(100, (i) => agentUpdate(i, i + 1)),
    ...times(50, (i) => workspaceUpdate(i, i + 1)),
    ...times(50, (i) => pong(i + 1)),
  ];
  const pairs = messages.flatMap((message) => [counted(json(message)), counted(tp1.encodeOutbound(message))]);

  const tp3 = new TurbopaseoServerSession(createNodeTpDeflateCodec(), 3);
  const coalescer = new TurbopaseoOutboundCoalescer();
  const legacy: Buffer[] = [];
  const frames: Uint8Array[] = [];
  const send = (batch: Json[], output: Uint8Array[] = []): void => {
    for (const message of batch) {
      coalescer.enqueueMessage(message);
      legacy.push(Buffer.from([0]), counted(json(message)));
    }
    for (const bytes of output) {
      coalescer.enqueueBinary(bytes);
      legacy.push(Buffer.from([1]), counted(bytes));
    }
    for (let flushed = coalescer.flush(tp3); flushed; flushed = coalescer.flush(tp3)) {
      frames.push(flushed.frame);
    }
  };
  // The first frame is compressed with the static dictionary, which both sides must share.
  tp3.setWanMode(true);
  send(bootstrap);
  tp3.setWanMode(false);
  for (let tick = 0; tick < 24; tick++) {
    // Every third burst is long enough to be compressed.
    const length = tick % 3 ? 5 : 80;
    const lines = Array.from({ length }, (_, i) => terminalOutput(tick % 3, `line ${tick}.${i}\r\n`));
    send(burst(tick), lines);
  }
  const compression = new Set(frames.map((frame) => frame[1]! & 0x03));
  assert.deepEqual([...compression].sort(), [0, 2, 3], "plain, LZ4 and dictionary frames");

  fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(path.join(folder, "tp1.bin"), Buffer.concat(pairs));
  fs.writeFileSync(
    path.join(folder, "tp3.bin"),
    Buffer.concat([count(legacy.length / 2), ...legacy, count(frames.length), ...frames.map(counted)]),
  );
}

/** Splits a file of byte strings that each follow their length. */
function reader(file: string) {
  const bytes = fs.readFileSync(file);
  let pos = 0;
  const number = (): number => {
    pos += 4;
    return bytes.readUInt32LE(pos - 4);
  };
  const next = (): Buffer => {
    const length = number();
    pos += length;
    return bytes.subarray(pos - length, pos);
  };
  return { number, next, atEnd: () => pos >= bytes.byteLength };
}

/** Joins what a TP3 client sends as one: typed text, and the last of several sizes. */
function joined(messages: Json[]): Json[] {
  const out: Json[] = [];
  for (const { message } of messages as { message: Json }[]) {
    const last = out.at(-1);
    const input = message.message as Json | undefined;
    const previous = last?.message as Json | undefined;
    const continues =
      message.type === "terminal_input" &&
      last?.type === "terminal_input" &&
      last.terminalId === message.terminalId &&
      previous?.type === input?.type;
    if (continues && input?.type === "input") {
      out[out.length - 1] = { ...last, message: { ...previous, data: `${previous?.data}${input.data}` } };
    } else if (continues && input?.type === "resize") {
      out[out.length - 1] = message;
    } else {
      out.push(message);
    }
  }
  return out;
}

function read(folder: string): void {
  const parse = (bytes: Buffer): Json => JSON.parse(bytes.toString());

  const pairs = reader(path.join(folder, "tp1-c2s.bin"));
  // The test writes one frame for each message, in the newest version.
  const single = new TurbopaseoServerSession(createNodeTpDeflateCodec(), 3);
  let compared = 0;
  while (!pairs.atEnd()) {
    const expected = parse(pairs.next());
    const decoded = single.decodeInbound(pairs.next()).map((inbound) => inbound.message);
    assert.deepEqual(decoded, [expected], `message ${compared}`);
    compared++;
  }

  const file = reader(path.join(folder, "tp3-c2s.bin"));
  const tp3 = new TurbopaseoServerSession(createNodeTpDeflateCodec(), 3);
  const expected = Array.from({ length: file.number() }, () => parse(file.next()));
  const decoded = Array.from({ length: file.number() }, () => file.next())
    .flatMap((frame) => tp3.decodeInbound(frame))
    .map((inbound) => inbound.message as Json);
  assert.deepEqual(joined(decoded), joined(expected), "batched messages");
  assert.ok(compared > 0 && expected.length > 0);
  console.log(`the daemon reads ${compared + expected.length} messages of hexu-ui as they were meant`);
}

const [mode, folder] = process.argv.slice(2);
if (mode === "write" && folder) write(folder);
else if (mode === "read" && folder) read(folder);
else {
  console.error("usage: bun scripts/tp-wire-fixture.ts write|read <folder>");
  process.exit(2);
}
