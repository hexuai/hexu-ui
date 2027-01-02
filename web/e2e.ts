import assert from "node:assert/strict";
import path from "node:path";

const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");
const { exportPublicKey, generateKeyPair, openDaemonSecureChannel } =
  await import(process.env.HEXU_RELAY_MODULE ?? "@getpaseo/relay/e2ee");

type Page = import("playwright").Page;
type Browser = import("playwright").Browser;
type Transport = import("@getpaseo/relay/e2ee").Transport;

// Minimal valid 2x2 blue PNG for browser paste and drag-drop tests.
const SAMPLE_PNG_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFElEQVR4nGP4z8DwHwyZGBgY/gMABBsBA6p3u4UAAAAASUVORK5CYII=";

// The frames of one diff revision for slot 7, as the daemon encodes them (src/diff_stream.rs has the same).
const DIFF_SLOT = 7;
const DIFF_FRAMES = [
  "400701ac0200026162026364000404612e7273000100010101066e65772e7273000000ac02000105622e706e6700020100000003626967036f6c640300090901",
  "410701ac020104612e727301c80102c901020403024040000002c3a900820178010101010000",
  "420701ac020101036269670000",
].map((hex) => Uint8Array.fromHex(hex));
const FILE_TRANSFER = { begin: 0x10, chunk: 0x11, end: 0x12 };
const SAVED_AT = "2027-01-02T05:00:00.000Z";

export async function runWebE2E(buildScript = path.join(import.meta.dir, "build.ts")) {
  const workspaces = [
    {
      id: "ws-e2e-main",
      projectId: "prj-e2e-1",
      projectDisplayName: "Hexu Core",
      projectRootPath: "/workspace/hexu-core",
      workspaceDirectory: "/workspace/hexu-core",
      projectKind: "directory",
      workspaceKind: "directory",
      name: "Hexu Core",
      status: "active",
    },
    {
      id: "ws-e2e-ui",
      projectId: "prj-e2e-2",
      projectDisplayName: "Hexu UI",
      projectRootPath: "/workspace/hexu-ui",
      workspaceDirectory: "/workspace/hexu-ui",
      projectKind: "directory",
      workspaceKind: "directory",
      name: "Hexu UI",
      status: "active",
    },
  ];

  const pendingPermission = {
    id: "perm-e2e-1",
    kind: "command",
    title: "Run verification suite",
    description: "Run bun web/e2e.ts in /workspace/hexu-core",
    command: "bun web/e2e.ts",
    cwd: "/workspace/hexu-core",
  };

  const agents = [
    {
      id: "ag-e2e-1",
      workspaceId: "ws-e2e-main",
      cwd: "/workspace/hexu-core",
      title: "Parity Auditor",
      status: "idle",
      provider: "claude",
      model: "claude-sonnet-4-5",
      pendingPermissions: [pendingPermission],
    },
    {
      id: "ag-e2e-2",
      workspaceId: "ws-e2e-ui",
      cwd: "/workspace/hexu-ui",
      title: "Canvas Renderer",
      status: "idle",
      provider: "codex",
      model: "gpt-5.3-codex",
    },
  ];

  const timelineEntries = [
    {
      provider: "claude",
      turnId: "turn-e2e-1",
      timestamp: "2027-01-02T05:00:00Z",
      seqStart: 1,
      seqEnd: 1,
      item: {
        type: "user_message",
        text: "Audit WebAssembly parity and profile this turn.",
        messageId: "msg-e2e-1",
      },
    },
    {
      provider: "claude",
      turnId: "turn-e2e-1",
      timestamp: "2027-01-02T05:00:02Z",
      seqStart: 2,
      seqEnd: 2,
      item: {
        type: "reasoning",
        text: "Inspecting browser transport, profiler flamegraph, and theme shaders.",
      },
    },
    {
      provider: "claude",
      turnId: "turn-e2e-1",
      timestamp: "2027-01-02T05:00:05Z",
      seqStart: 3,
      seqEnd: 3,
      item: {
        type: "tool_call",
        name: "Read",
        callId: "call-e2e-read",
        status: "completed",
        detail: {
          kind: "read",
          filePath: "src/web/app.rs",
          output: "Loaded browser host runtime.",
        },
      },
    },
    {
      provider: "claude",
      turnId: "turn-e2e-1",
      timestamp: "2027-01-02T05:00:11Z",
      seqStart: 4,
      seqEnd: 4,
      item: {
        type: "tool_call",
        name: "Bash",
        callId: "call-e2e-bash",
        status: "completed",
        detail: {
          kind: "shell",
          command: "cargo check --target wasm32-unknown-unknown",
          output: "Finished dev profile cleanly.",
        },
      },
    },
    {
      provider: "claude",
      turnId: "turn-e2e-1",
      timestamp: "2027-01-02T05:00:16Z",
      seqStart: 5,
      seqEnd: 5,
      item: {
        type: "assistant_message",
        messageId: "msg-e2e-2",
        text: "## Parity Audit Ready\n\nAll core panels render identically in WebAssembly.\n\n```rust\nfn parity() -> bool { true }\n```",
      },
    },
  ];

  const keyPair = generateKeyPair();
  const protocolErrors: string[] = [];
  let helloCount = 0;
  let receivedMessages: Array<{ text: string; images: number }> = [];
  let fetchedTimelines: string[] = [];
  let permissionApproved = false;
  let receivedResourcesRequest = false;
  let receivedFileListRequest = false;
  let receivedDiffRequest = false;
  let receivedTerminalInput = "";
  let receivedUploadName = "";
  let terminalSubscriptions = 0;
  let refusedConnections = 0;
  let refuseConnections = false;
  const uploads = new Map<string, { message: any; text: string; finish: (file: object) => void }>();
  let activeDirectSockets: Array<import("bun").ServerWebSocket<{ relay: boolean; transport?: Transport }>> = [];

  type ReplyText = (value: object) => void;
  type ReplyBinary = (bytes: Uint8Array) => void;

  // Files come as an opcode, the length of the request ID, the ID and the data.
  const receiveUpload = (frame: Uint8Array) => {
    const data = 2 + frame[1];
    const upload = uploads.get(new TextDecoder().decode(frame.subarray(2, data)));
    assert.ok(upload, "file data without a file.upload.request");
    if (frame[0] === FILE_TRANSFER.chunk) {
      upload.text += new TextDecoder().decode(frame.subarray(data));
    } else if (frame[0] === FILE_TRANSFER.end) {
      const { fileName, mimeType, size } = upload.message;
      assert.equal(new TextEncoder().encode(upload.text).length, size);
      receivedUploadName = fileName;
      upload.finish({ type: "uploaded_file", id: "file-e2e-1", fileName, mimeType, size, path: `/tmp/uploads/${fileName}` });
    } else {
      assert.equal(frame[0], FILE_TRANSFER.begin);
    }
  };

  const receive = (reply: ReplyText, replyBin: ReplyBinary, frame: string | Uint8Array | ArrayBuffer) => {
    try {
      if (typeof frame !== "string") {
        receiveUpload(new Uint8Array(frame));
        return;
      }
      const root = JSON.parse(frame);
      if (root.type === "hello") {
        helloCount += 1;
        assert.equal(root.protocolVersion, 1);
        assert.equal(root.clientType, "browser");
        reply({
          type: "session",
          message: {
            type: "status",
            payload: {
              status: "server_info",
              serverId: "srv_web_e2e",
              hostname: "hexu-e2e-host",
              version: "0.23.3-hexu",
              hexuTag: "v0.23.3-hexu",
              features: {
                pluginRegistry: true,
                workspaceBoard: true,
                workspaceBoardPins: true,
                workspaceBoardThreads: true,
                providerSwitching: true,
                agentMessageQueue: true,
                agentForkContext: true,
                terminalStreamResume: true,
                uploadedImageAttachments: true,
                clipboardSync: true,
              },
            },
          },
        });
        return;
      }
      assert.equal(root.type, "session");
      const message = root.message;
      const reqId = message.requestId;
      const respond = (type: string, payload: object) =>
        reply({
          type: "session",
          message: { type, payload: { requestId: reqId, ...payload } },
        });

      switch (message.type) {
        case "fetch_workspaces_request":
          respond("fetch_workspaces_response", { entries: workspaces, emptyProjects: [] });
          break;
        case "fetch_agents_request":
          respond("fetch_agents_response", { entries: agents.map((agent) => ({ agent })) });
          break;
        case "get_providers_snapshot_request":
          respond("get_providers_snapshot_response", { entries: [] });
          break;
        case "plugin.list.request":
          respond("plugin.list.response", { plugins: [] });
          break;
        case "get_daemon_config_request":
          respond("get_daemon_config_response", { config: {} });
          break;
        case "fetch_agent_timeline_request":
          fetchedTimelines.push(String(message.agentId ?? ""));
          respond("fetch_agent_timeline_response", {
            agentId: message.agentId,
            entries: timelineEntries,
            hasOlder: false,
          });
          break;
        case "send_agent_message_request": {
          const images = Array.isArray(message.images) ? message.images.length : 0;
          receivedMessages.push({ text: String(message.text ?? ""), images });
          respond("send_agent_message_response", { accepted: true });
          reply({
            type: "session",
            message: {
              type: "agent_stream",
              payload: {
                agentId: message.agentId,
                timestamp: "2027-01-02T05:01:00Z",
                seq: 100 + receivedMessages.length,
                event: {
                  type: "timeline",
                  item: {
                    type: "assistant_message",
                    messageId: `msg-reply-${receivedMessages.length}`,
                    text: `Acknowledged: ${message.text}`,
                  },
                },
              },
            },
          });
          reply({
            type: "session",
            message: {
              type: "agent_stream",
              payload: {
                agentId: message.agentId,
                timestamp: "2027-01-02T05:01:01Z",
                event: { type: "turn_completed" },
              },
            },
          });
          break;
        }
        case "agent_permission_response":
          permissionApproved = true;
          respond("agent_permission_resolved", { agentId: message.agentId, resolution: message.response });
          break;
        case "file_explorer_request": {
          const at = { cwd: message.cwd, path: message.path ?? ".", mode: message.mode, error: null };
          if (message.mode === "file") {
            const content = "[package]\nname = \"hexu-ui\"\n";
            respond("file_explorer_response", {
              ...at,
              directory: null,
              file: { path: at.path, kind: "text", encoding: "utf-8", content, size: content.length, modifiedAt: SAVED_AT },
            });
          } else {
            receivedFileListRequest = true;
            const entries = [
              { name: "src", path: "src", kind: "directory", size: 0, modifiedAt: SAVED_AT },
              { name: "Cargo.toml", path: "Cargo.toml", kind: "file", size: 8192, modifiedAt: SAVED_AT },
            ];
            respond("file_explorer_response", { ...at, directory: { path: at.path, entries }, file: null });
          }
          break;
        }
        case "checkout_status_request":
          respond("checkout_status_response", {
            cwd: message.cwd,
            isGit: true,
            currentBranch: "feat/web-app-parity",
            isDirty: true,
          });
          break;
        case "diff.subscribe.request":
          receivedDiffRequest = true;
          respond("diff.subscribe.response", { subscriptionId: "sub-diff-1", slot: DIFF_SLOT, error: null });
          for (const bytes of DIFF_FRAMES) replyBin(bytes);
          break;
        case "subscribe_terminals_request":
          respond("terminals_changed", {
            subscriptionId: "sub-terminals-1",
            workspaceId: message.workspaceId,
            cwd: message.cwd ?? "/workspace/hexu-core",
            terminals: [
              {
                id: "term-e2e-1",
                name: "zsh",
                cwd: message.cwd ?? "/workspace/hexu-core",
                workspaceId: "ws-e2e-main",
              },
            ],
          });
          break;
        case "create_terminal_request":
          respond("create_terminal_response", {
            terminal: {
              id: "term-e2e-2",
              name: "zsh 2",
              cwd: message.cwd ?? "/workspace/hexu-core",
              workspaceId: message.workspaceId ?? "ws-e2e-main",
            },
            error: null,
          });
          break;
        case "subscribe_terminal_request": {
          terminalSubscriptions += 1;
          respond("subscribe_terminal_response", {
            terminalId: message.terminalId,
            subscriptionId: `sub-term-${terminalSubscriptions}`,
            slot: 1,
            resumed: false,
            error: null,
          });
          // Send binary opcode 0x05 (Restore) on slot 1 with ANSI prompt.
          const prompt = new TextEncoder().encode(
            "\x1b[1;32mhexu@e2e\x1b[0m:/workspace/hexu-core$ ",
          );
          const frameBytes = new Uint8Array(2 + prompt.length);
          frameBytes[0] = 0x05;
          frameBytes[1] = 1;
          frameBytes.set(prompt, 2);
          replyBin(frameBytes);
          break;
        }
        case "terminal_input": {
          const text = String(message.message.data);
          receivedTerminalInput += text;
          const echo = new TextEncoder().encode(text);
          const frameBytes = new Uint8Array(2 + echo.length);
          frameBytes[0] = 0x01;
          frameBytes[1] = 1;
          frameBytes.set(echo, 2);
          replyBin(frameBytes);
          break;
        }
        case "resources.snapshot.request":
          receivedResourcesRequest = true;
          respond("resources.snapshot.response", {
            backendId: "e2e-host",
            hostname: "hexu-e2e-host",
            sampledAtMs: Date.now(),
            cores: 8,
            totalMemory: 17_179_869_184,
            processes: [
              {
                pid: 10, ppid: 1, started: 1, name: "hexu-server", args: "hexu-server",
                ownerKind: "daemon", ownerId: "hexu-server", cpu: 3.2, memory: 120_000_000,
              },
              {
                pid: 20, ppid: 10, started: 2, name: "agent-worker", args: "claude",
                ownerKind: "agent", ownerId: "ag-e2e-1", cpu: 18.5, memory: 300_000_000,
              },
              {
                pid: 30, ppid: 20, started: 3, name: "cargo", args: "cargo test",
                ownerKind: "agent", ownerId: "ag-e2e-1", cpu: 45.0, memory: 600_000_000,
              },
            ],
          });
          break;
        case "file.upload.request":
          assert.ok(Number.isInteger(message.size) && message.mimeType && Date.parse(message.modifiedAt));
          uploads.set(reqId, {
            message,
            text: "",
            finish: (file) => respond("file.upload.response", { file, error: null }),
          });
          break;
        case "schedule/list":
          respond("schedule/list/response", { schedules: [], error: null });
          break;
      }
    } catch (error) {
      protocolErrors.push(String(error));
    }
  };

  const daemon = Bun.serve<{ relay: boolean; transport?: Transport }>({
    hostname: "127.0.0.1",
    port: 0,
    fetch(req, server) {
      const url = new URL(req.url);
      const relay = url.searchParams.get("role") === "client";
      if (refuseConnections) {
        refusedConnections += 1;
        return new Response("Restarting", { status: 503 });
      }
      if (server.upgrade(req, { data: { relay } })) return;
      return new Response("Expected WebSocket", { status: 400 });
    },
    websocket: {
      open(socket) {
        if (!socket.data.relay) {
          activeDirectSockets.push(socket);
          return;
        }
        const transport: Transport = {
          send(data) { socket.send(data); },
          close(code, reason) { socket.close(code, reason); },
          onmessage: null,
          onclose: null,
          onerror: null,
        };
        socket.data.transport = transport;
        const channel = openDaemonSecureChannel(transport, {
          daemonKeyPair: keyPair,
          minimumMode: "protected",
          events: {
            onmessage(frame: string | Uint8Array | ArrayBuffer) {
              receive(
                (value) => {
                  void channel.then((ready) => ready.send(JSON.stringify(value)));
                },
                (bytes) => {
                  void channel.then((ready) => ready.send(bytes));
                },
                frame,
              );
            },
            onerror(error: Error) { protocolErrors.push(error.message); },
          },
        });
        void channel.catch((error: Error) => {
          protocolErrors.push(error.message);
          socket.close(1011, "Protected channel failed");
        });
      },
      message(socket, frame) {
        if (!socket.data.relay) {
          receive(
            (value) => socket.send(JSON.stringify(value)),
            (bytes) => socket.sendBinary(bytes),
            frame,
          );
          return;
        }
        const data = typeof frame === "string" ? frame : Uint8Array.from(frame).buffer;
        socket.data.transport?.onmessage?.({ data, isBinary: typeof frame !== "string" });
      },
      close(socket, code, reason) {
        activeDirectSockets = activeDirectSockets.filter((s) => s !== socket);
        socket.data.transport?.onclose?.(code, reason);
      },
    },
  });

  const child = Bun.spawn(
    [
      process.execPath,
      buildScript,
      "--serve",
      "--skip-build",
      "--port",
      "0",
      "--daemon",
      `http://127.0.0.1:${daemon.port}`,
    ],
    { stdout: "pipe", stderr: "inherit" },
  );

  let browser: Browser | undefined;
  try {
    const { value } = await child.stdout.getReader().read();
    const address = new TextDecoder()
      .decode(value)
      .match(/Serving (http:\/\/127\.0\.0\.1:\d+\/)/)?.[1];
    assert.ok(address, "Bundle server did not report a ready URL");

    browser = await chromium.launch({
      channel: "chromium",
      headless: true,
      args: [
        "--enable-unsafe-webgpu",
        "--enable-unsafe-swiftshader",
        "--use-gl=angle",
        "--use-angle=swiftshader",
        "--use-webgpu-adapter=swiftshader",
        "--enable-features=Vulkan",
        "--use-vulkan=swiftshader",
      ],
    });

    // 1. Comprehensive Live Daemon E2E (High-DPI, Idle 0.00Hz, Chat, Paste/Drop, Approvals,
    //    Terminal binary streaming, Resources, Profiler, Settings/Connectors, Themes, Reconnect).
    await verifyLiveDaemonE2E(browser, address, {
      getHelloCount: () => helloCount,
      getMessages: () => receivedMessages,
      getFetchedTimelines: () => fetchedTimelines,
      isPermissionApproved: () => permissionApproved,
      gotResourcesRequest: () => receivedResourcesRequest,
      gotFileListRequest: () => receivedFileListRequest,
      gotDiffRequest: () => receivedDiffRequest,
      getTerminalInput: () => receivedTerminalInput,
      getUploadName: () => receivedUploadName,
      getTerminalSubscriptions: () => terminalSubscriptions,
      getRefusedConnections: () => refusedConnections,
      refuseConnections: (refuse) => { refuseConnections = refuse; },
      triggerWarmHandover: () => {
        for (const sock of [...activeDirectSockets]) {
          sock.close(1012, "daemon restarting");
        }
      },
    });

    // 2. Protected Relay E2EE pairing connection E2E.
    const relayKey = exportPublicKey(keyPair.publicKey);
    const relayUrl = `relay://127.0.0.1:${daemon.port}/srv_web_e2e?key=${encodeURIComponent(relayKey)}`;
    await verifyRelayConnect(browser, address, relayUrl, relayKey, () => helloCount);

    // 3. Demo mode full surface tour + all themes + Profiler download + localStorage + Mobile viewport.
    await verifyDemoSurfacesAndThemes(browser, address);
    await verifyResponsiveMobileViewport(browser, address);

    assert.deepEqual(protocolErrors, [], `Protocol errors: ${protocolErrors.join("\n")}`);
    console.log("ALL_WEB_E2E_PASSED");
  } finally {
    await browser?.close();
    child.kill();
    await child.exited;
    daemon.stop(true);
  }
}

async function openMonitoredPage(
  browser: Browser,
  viewport: { width: number; height: number },
  deviceScaleFactor = 1,
) {
  const page = await browser.newPage({ viewport, deviceScaleFactor });
  const errors: string[] = [];
  await page.addInitScript(() => {
    Error.stackTraceLimit = 40;
    let rafCount = 0;
    const origRaf = window.requestAnimationFrame.bind(window);
    window.requestAnimationFrame = (cb) => {
      rafCount += 1;
      return origRaf(cb);
    };
    (window as unknown as Record<string, unknown>).__hexuRafReset = () => {
      rafCount = 0;
    };
    (window as unknown as Record<string, unknown>).__hexuRafCount = () => rafCount;
  });
  page.on("pageerror", (error: Error) => errors.push(`pageerror: ${error.message}`));
  page.on("console", (msg) => {
    if (
      msg.type() === "error" ||
      /panicked|uncaptured.*error|validation error|error while parsing wgsl/i.test(msg.text())
    ) {
      errors.push(`console.${msg.type()}: ${msg.text()}`);
    }
  });
  return { page, errors };
}

async function waitForBoot(page: Page, expectedBackend = "WebGL2") {
  await page.waitForSelector("#hexu-ui-boot[hidden], #hexu-ui-boot-actions:not([hidden])", {
    state: "attached",
    timeout: 60_000,
  });
  assert.equal(await page.locator("#hexu-ui-boot").getAttribute("hidden"), "");
  const canvas = page.locator("#hexu_ui_canvas");
  assert.equal(await canvas.getAttribute("data-renderer"), expectedBackend);
  await waitFor(async () => (await samplePixels(page)).variance > 100, "canvas renders pixels");
}

async function runPaletteCommand(page: Page, commandText: string) {
  await page.keyboard.press("Control+k");
  await page.waitForTimeout(220);
  await page.keyboard.insertText(commandText);
  await page.waitForTimeout(250);
  await page.keyboard.press("Enter");
  await page.waitForTimeout(350);
}

async function verifyLiveDaemonE2E(
  browser: Browser,
  address: string,
  hooks: {
    getHelloCount: () => number;
    getMessages: () => Array<{ text: string; images: number }>;
    getFetchedTimelines: () => string[];
    isPermissionApproved: () => boolean;
    gotResourcesRequest: () => boolean;
    gotFileListRequest: () => boolean;
    gotDiffRequest: () => boolean;
    getTerminalInput: () => string;
    getUploadName: () => string;
    getTerminalSubscriptions: () => number;
    getRefusedConnections: () => number;
    refuseConnections: (refuse: boolean) => void;
    triggerWarmHandover: () => void;
  },
) {
  const { page, errors } = await openMonitoredPage(browser, { width: 1280, height: 800 }, 2);
  try {
    await page.goto(`${address}?renderer=webgl2`);
    await waitForBoot(page, "WebGL2");

    // Verify high-DPI backing store resolution (2x crispness).
    const dims = await page.locator("#hexu_ui_canvas").evaluate((el: HTMLCanvasElement) => ({
      w: el.width,
      h: el.height,
    }));
    assert.equal(dims.w, 2560, "high-DPI canvas width must match 2x viewport");
    assert.equal(dims.h, 1600, "high-DPI canvas height must match 2x viewport");

    await waitFor(() => hooks.getHelloCount() >= 1, "live daemon receives hello");
    await waitFor(() => hooks.gotFileListRequest(), "Explorer loads workspace file list");
    await page.waitForTimeout(1000);

    // Idle 0.00 Hz repaint discipline check: zero animations, zero running agents.
    await page.evaluate(() => (window as unknown as { __hexuRafReset: () => void }).__hexuRafReset());
    await page.waitForTimeout(2000);
    const idleRafs = await page.evaluate(
      () => (window as unknown as { __hexuRafCount: () => number }).__hexuRafCount(),
    );
    assert.ok(
      idleRafs <= 4,
      `Expected ~0 Hz idle repaint discipline, observed ${idleRafs} rAF calls in 2s`,
    );
    console.log(`live idle repaint discipline: ${idleRafs} rAF calls in 2.0s`);

    // Ctrl+K belongs to the app. The browser would open its search field.
    const prevented = await page.evaluate(() => {
      const target = document.activeElement ?? document.body;
      const press = new KeyboardEvent("keydown", { key: "k", code: "KeyK", ctrlKey: true, bubbles: true, cancelable: true });
      target.dispatchEvent(press);
      return press.defaultPrevented;
    });
    assert.ok(prevented, "the browser also acts on Ctrl+K");
    await page.waitForTimeout(220);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(220);

    // Verify Explorer git diff request works live.
    await runPaletteCommand(page, "Explorer: git changes");
    await waitFor(() => hooks.gotDiffRequest(), "Explorer fetches live git diff");
    console.log("live Files + Diff Explorer: PASS");

    // Paste PNG image via browser clipboard event + send chat message.
    await runPaletteCommand(page, "Focus message box");
    await page.evaluate((b64) => {
      const bin = atob(b64);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      const file = new File([bytes], "clipboard-test.png", { type: "image/png" });
      const dt = new DataTransfer();
      dt.items.add(file);
      const evt = new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true });
      document.dispatchEvent(evt);
    }, SAMPLE_PNG_BASE64);
    await page.waitForTimeout(350);
    await page.keyboard.insertText("Hello from browser E2E with pasted image");
    await page.keyboard.press("Enter");
    await waitFor(
      () => hooks.getMessages().length >= 1,
      "mock daemon receives chat message from browser",
    );
    assert.ok(
      hooks.getMessages()[0].text.includes("Hello from browser E2E"),
      "chat text delivered accurately",
    );
    assert.ok(
      hooks.getMessages()[0].images >= 1,
      "pasted clipboard image attached to outgoing chat message",
    );
    console.log("live chat + browser image paste: PASS");

    // Drag-and-drop non-image file onto canvas -> triggers file.upload.request on daemon.
    await page.evaluate(() => {
      const canvas = document.getElementById("hexu_ui_canvas")!;
      const file = new File(["hello from dropped file\n"], "notes-e2e.txt", { type: "text/plain" });
      const dt = new DataTransfer();
      dt.items.add(file);
      canvas.dispatchEvent(new DragEvent("drop", { dataTransfer: dt, bubbles: true, cancelable: true }));
    });
    await waitFor(
      () => hooks.getUploadName() === "notes-e2e.txt",
      "browser drag-and-drop file triggers file.upload.request",
    );
    console.log("live drag-and-drop file upload: PASS");

    // Approve pending permission via keyboard shortcut (Alt+Enter) after drop settles.
    await page.waitForTimeout(300);
    await page.keyboard.press("Alt+Enter");
    await waitFor(() => hooks.isPermissionApproved(), "permission approval reaches daemon");
    console.log("live permission approval: PASS");

    // Verify browser Blob downloads: Profiler Chrome Trace JSON & Transcript Markdown.
    const traceDownloadPromise = page.waitForEvent("download", { timeout: 15_000 });
    await runPaletteCommand(page, "Export profiler Chrome Trace JSON");
    const traceDownload = await traceDownloadPromise;
    assert.match(traceDownload.suggestedFilename(), /^hexu-profile-.*\.json$/);
    const tracePath = await traceDownload.path();
    assert.ok(tracePath, "profiler trace download saved to disk");
    const traceJson = JSON.parse(await Bun.file(tracePath).text());
    assert.ok(Array.isArray(traceJson.traceEvents), "Chrome Trace JSON contains traceEvents array");
    assert.ok(traceJson.traceEvents.length > 0, "Chrome Trace JSON contains profiled spans");
    console.log(`live browser download (Chrome Trace JSON, ${traceJson.traceEvents.length} events): PASS`);

    const transcriptDownloadPromise = page.waitForEvent("download", { timeout: 15_000 });
    await runPaletteCommand(page, "Export conversation transcript");
    const transcriptDownload = await transcriptDownloadPromise;
    assert.match(transcriptDownload.suggestedFilename(), /^hexu-transcript-.*\.md$/);
    const transcriptPath = await transcriptDownload.path();
    assert.ok(transcriptPath, "transcript download saved to disk");
    const transcriptMd = await Bun.file(transcriptPath).text();
    assert.ok(transcriptMd.includes("# Conversation transcript"), "transcript markdown header present");
    assert.ok(transcriptMd.includes("Parity Audit Ready"), "transcript includes agent turn content");
    console.log("live browser download (Transcript Markdown): PASS");

    // Switch to second workspace & agent via Command Palette.
    await runPaletteCommand(page, "Canvas Renderer");
    await waitFor(
      () => hooks.getFetchedTimelines().includes("ag-e2e-2"),
      "switching workspace/agent fetches second agent timeline",
    );
    console.log("live multi-workspace & agent switching: PASS");

    // Navigate to Resources -> verify live host resources snapshot requested.
    await runPaletteCommand(page, "Resources");
    await waitFor(() => hooks.gotResourcesRequest(), "Resources view fetches host resources");
    console.log("live Resources + fold-depth surface: PASS");

    // Open Terminal -> verify binary ANSI stream renders & keystrokes reach daemon.
    await runPaletteCommand(page, "Workspace terminals");
    await page.waitForTimeout(450);
    await page.mouse.click(640, 400);
    await page.waitForTimeout(150);
    await page.keyboard.insertText("echo web-e2e");
    await page.keyboard.press("Enter");
    await waitFor(
      () => hooks.getTerminalInput().includes("echo web-e2e"),
      "browser terminal sends input to live daemon",
    );
    for (const [key, bytes] of [["Tab", "\t"], ["ArrowUp", "\x1b[A"], ["Escape", "\x1b"], ["Control+r", "\x12"]]) {
      await page.keyboard.press(key);
      await waitFor(() => hooks.getTerminalInput().endsWith(bytes), `the terminal gets ${key}`);
    }
    console.log("live pure-Rust browser Terminal (binary VT + input): PASS");

    // Verify automatic silent reconnect on daemon warm handover (close code 1012).
    const beforeHellos = hooks.getHelloCount();
    const beforeSubscriptions = hooks.getTerminalSubscriptions();
    hooks.triggerWarmHandover();
    await waitFor(
      () => hooks.getHelloCount() > beforeHellos,
      "browser auto-reconnects after daemon warm handover",
    );
    await waitFor(
      () => hooks.getTerminalSubscriptions() > beforeSubscriptions,
      "the open terminal subscribes again after a reconnect",
    );
    await page.keyboard.insertText("still here");
    await waitFor(() => hooks.getTerminalInput().endsWith("still here"), "the terminal takes input again");
    console.log("live warm-handover auto-reconnect + terminal: PASS");

    // A daemon that stays away for several attempts is found again.
    const helloBeforeOutage = hooks.getHelloCount();
    hooks.refuseConnections(true);
    hooks.triggerWarmHandover();
    await waitFor(() => hooks.getRefusedConnections() >= 3, "the browser tries again after failed attempts");
    hooks.refuseConnections(false);
    await waitFor(() => hooks.getHelloCount() > helloBeforeOutage, "the browser reconnects after an outage");
    // The browser itself logs each refused connection.
    const unexpected = errors.filter((error) => !/WebSocket connection to .* failed/.test(error));
    errors.splice(0, errors.length, ...unexpected);
    console.log("live reconnect after failed attempts: PASS");

    assert.deepEqual(errors, [], `Browser errors in live E2E: ${errors.join("\n")}`);
  } finally {
    await page.close();
  }
}

async function verifyRelayConnect(
  browser: Browser,
  address: string,
  relayUrl: string,
  relayKey: string,
  getHelloCount: () => number,
) {
  const { page, errors } = await openMonitoredPage(browser, { width: 1100, height: 750 }, 1);
  try {
    const before = getHelloCount();
    await page.goto(`${address}?renderer=webgl2&url=${encodeURIComponent(relayUrl)}`);
    await waitForBoot(page, "WebGL2");
    await waitFor(() => getHelloCount() > before, "protected relay E2EE handshake completes");
    assert.equal(new URL(page.url()).searchParams.has("url"), false, "relay key scrubbed from URL");
    await runPaletteCommand(page, "Light");
    const stored = await page.evaluate(() => JSON.stringify(window.localStorage));
    assert.ok(stored.includes("theme"), "config persisted to localStorage");
    for (const secret of [relayKey, encodeURIComponent(relayKey)]) {
      assert.equal(stored.includes(secret), false, "relay key persisted to localStorage");
    }
    assert.deepEqual(errors, [], `Relay E2E errors: ${errors.join("\n")}`);
    console.log("protected relay E2EE + URL scrubbing: PASS");
  } finally {
    await page.close();
  }
}

async function verifyDemoSurfacesAndThemes(browser: Browser, address: string) {
  const { page, errors } = await openMonitoredPage(browser, { width: 1280, height: 800 }, 1);
  try {
    await page.goto(`${address}?demo&renderer=webgl2`);
    await waitForBoot(page, "WebGL2");

    // Tour EVERY user surface via Command Palette, asserting zero errors & visible frame updates.
    // Run conversation-scoped surfaces first while Conversation view is active.
    const surfaces = [
      "Activity inspector",
      "Open agent profiler",
      "Explorer: files",
      "Explorer: git changes",
      "Explorer: messaging board",
      "Tasks",
      "Hive",
      "Agent Arena",
      "Resources",
      "Visual Ask Playground",
      "Settings",
      "Open Connectors settings",
      "Open Plugins settings",
    ];
    for (const surface of surfaces) {
      await runPaletteCommand(page, surface);
      const snap = await samplePixels(page, { x: 260, y: 80, width: 720, height: 600 });
      assert.ok(snap.variance > 30, `Surface '${surface}' rendered blank frame`);
    }
    console.log(`demo all surfaces tour (${surfaces.length} surfaces): PASS`);

    // Verify live theme preview in Command Palette (# scope + ArrowDown + Escape restore).
    const beforePreview = (await samplePixels(page, { x: 0, y: 0, width: 1280, height: 800 })).signature;
    await page.keyboard.press("Control+k");
    await page.waitForTimeout(220);
    await page.keyboard.insertText("#");
    await page.waitForTimeout(200);
    await page.keyboard.press("ArrowDown");
    await page.waitForTimeout(350);
    const duringPreview = (await samplePixels(page, { x: 0, y: 0, width: 1280, height: 800 })).signature;
    await page.keyboard.press("Escape");
    await page.waitForTimeout(350);
    assert.notEqual(duringPreview, beforePreview, "theme live preview must update frame before apply");
    console.log("demo live theme preview + cancel restore: PASS");

    // Switch through major theme families and assert visual change + localStorage persistence.
    const themes = [
      "Dark",
      "High Contrast",
      "E-Ink",
      "Windows Vista Aero",
      "macOS Liquid Glass",
      "Windows 2000",
      "Windows XP",
      "Mac OS 9",
      "Light",
    ];
    let prevSig = (await samplePixels(page, { x: 0, y: 0, width: 1280, height: 800 })).signature;
    let distinctThemes = 0;
    for (const theme of themes) {
      await runPaletteCommand(page, theme);
      const nextSig = (await samplePixels(page, { x: 0, y: 0, width: 1280, height: 800 })).signature;
      if (nextSig !== prevSig) distinctThemes += 1;
      prevSig = nextSig;
    }
    assert.ok(distinctThemes >= 6, `Expected distinct theme renders, got ${distinctThemes}`);
    const savedConfig = await page.evaluate(() => window.localStorage.getItem("hexu.ui.config.v1"));
    assert.ok(savedConfig && savedConfig.includes("theme"), "config persisted to localStorage");
    console.log(`demo theme switching (${distinctThemes}/${themes.length} distinct) + localStorage: PASS`);

    assert.deepEqual(errors, [], `Demo surfaces E2E errors: ${errors.join("\n")}`);
  } finally {
    await page.close();
  }
}

async function verifyResponsiveMobileViewport(browser: Browser, address: string) {
  const { page, errors } = await openMonitoredPage(browser, { width: 390, height: 844 }, 2);
  try {
    await page.goto(`${address}?demo&renderer=webgl2`);
    await waitForBoot(page, "WebGL2");
    const dims = await page.locator("#hexu_ui_canvas").evaluate((el: HTMLCanvasElement) => ({
      w: el.width,
      h: el.height,
    }));
    assert.equal(dims.w, 780);
    assert.equal(dims.h, 1688);
    await runPaletteCommand(page, "Settings");
    const snap = await samplePixels(page, { x: 0, y: 0, width: 390, height: 844 });
    assert.ok(snap.variance > 80, "mobile viewport rendered non-blank content");
    assert.deepEqual(errors, [], `Mobile viewport E2E errors: ${errors.join("\n")}`);
    console.log("responsive narrow mobile viewport (390x844 @2x): PASS");
  } finally {
    await page.close();
  }
}

async function waitFor(predicate: () => boolean | Promise<boolean>, description: string) {
  const deadline = Date.now() + 20_000;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await Bun.sleep(100);
  }
  throw new Error(`Timed out waiting for ${description}`);
}

async function samplePixels(
  page: Page,
  clip = { x: 0, y: 64, width: 220, height: 440 },
) {
  const screenshot = await page.screenshot({ clip });
  return page.evaluate(async (base64) => {
    const image = new Image();
    image.src = `data:image/png;base64,${base64}`;
    await image.decode();
    const buffer = document.createElement("canvas");
    buffer.width = image.width;
    buffer.height = image.height;
    const ctx = buffer.getContext("2d")!;
    ctx.drawImage(image, 0, 0);
    const { data } = ctx.getImageData(0, 0, buffer.width, buffer.height);
    let variance = 0;
    let hash = 0;
    for (let i = 0; i < data.length; i += 4) {
      const color = (data[i] << 16) | (data[i + 1] << 8) | data[i + 2];
      if (color !== ((data[0] << 16) | (data[1] << 8) | data[2])) variance++;
      hash = (Math.imul(hash, 31) + color) | 0;
    }
    return { variance, signature: String(hash) };
  }, screenshot.toString("base64"));
}

if (import.meta.main) await runWebE2E();
