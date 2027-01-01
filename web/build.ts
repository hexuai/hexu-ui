#!/usr/bin/env bun
/**
 * Build and optionally serve the experimental hexu-ui Web (WASM) browser bundle.
 *
 * Usage:
 *   bun web/build.ts [--debug] [--out <dir>] [--no-opt]
 *   bun web/build.ts --serve [--port 4173] [--host 127.0.0.1] [--daemon http://127.0.0.1:6767] [--skip-build]
 */

import { existsSync, mkdirSync, readFileSync, statSync, copyFileSync, writeFileSync, lstatSync } from "node:fs";
import path from "node:path";

const WEB_DIR = path.resolve(import.meta.dir);
interface WebProject {
  root: string;
  html: string;
  standalone?: boolean;
}

const UI_PROJECT = { root: path.dirname(WEB_DIR), html: path.join(WEB_DIR, "index.html") };

interface CliOptions {
  release: boolean;
  outDir: string;
  optimize: boolean;
  serve: boolean;
  skipBuild: boolean;
  host: string;
  port: number;
  daemonUrl: string;
  wasmPlugins: string[];
}

function parseArgs(argv: string[], root: string): CliOptions {
  const opts: CliOptions = {
    release: true,
    outDir: path.join(root, "builds/hexu-ui-web"),
    optimize: true,
    serve: false,
    skipBuild: false,
    host: "127.0.0.1",
    port: 4173,
    daemonUrl: "http://127.0.0.1:6767",
    wasmPlugins: [],
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    switch (arg) {
      case "--debug":
        opts.release = false;
        break;
      case "--release":
        opts.release = true;
        break;
      case "--no-opt":
        opts.optimize = false;
        break;
      case "--serve":
        opts.serve = true;
        break;
      case "--wasm-plugin": {
        const dir = argv[++i];
        if (!dir || dir.startsWith("--")) throw new Error("--wasm-plugin needs a plugin directory");
        opts.wasmPlugins.push(path.resolve(dir));
        break;
      }
      case "--skip-build":
        opts.skipBuild = true;
        break;
      case "--out":
        opts.outDir = path.resolve(argv[++i] ?? "");
        break;
      case "--host":
        opts.host = argv[++i] ?? opts.host;
        break;
      case "--port": {
        const parsed = Number(argv[++i] ?? NaN);
        if (!Number.isInteger(parsed) || parsed < 0 || parsed > 65535) {
          throw new Error("Invalid --port value");
        }
        opts.port = parsed;
        break;
      }
      case "--daemon":
        opts.daemonUrl = argv[++i] ?? opts.daemonUrl;
        break;
      case "-h":
      case "--help":
        console.log(
          [
            "Build and optionally serve experimental hexu-ui Web (WASM).",
            "",
            "Options:",
            "  --release        Build release profile (default)",
            "  --debug          Build debug profile",
            "  --out <dir>      Output directory (default: builds/hexu-ui-web)",
            "  --no-opt         Skip wasm-opt even if installed",
            "  --wasm-plugin <dir>  Load a local ABI 1 client plugin; repeat for more plugins",
            "  --serve          Serve output locally and proxy /ws to --daemon",
            "  --skip-build     Skip cargo/wasm-bindgen when using --serve",
            "  --host <host>    Bind address for --serve (default: 127.0.0.1)",
            "  --port <port>    Listen port for --serve (default: 4173)",
            "  --daemon <url>   Daemon URL to proxy /ws to (default: http://127.0.0.1:6767)",
          ].join("\n"),
        );
        process.exit(0);
      default:
        throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function runOrThrow(cmd: string[], cwd: string): void {
  const proc = Bun.spawnSync(cmd, {
    cwd,
    stdout: "inherit",
    stderr: "inherit",
    env: process.env,
  });
  if (proc.exitCode !== 0) {
    throw new Error(`Command failed (${proc.exitCode}): ${cmd.join(" ")}`);
  }
}

function readLockedWasmBindgenVersion(root: string): string | null {
  const lockPath = path.join(root, "Cargo.lock");
  if (!existsSync(lockPath)) {
    return null;
  }
  const text = readFileSync(lockPath, "utf8");
  const match = text.match(/name = "wasm-bindgen"\r?\nversion = "([^"]+)"/);
  return match?.[1] ?? null;
}

function checkTools(root: string): void {
  const bindgen = Bun.spawnSync(["wasm-bindgen", "--version"], {
    stdout: "pipe",
    stderr: "pipe",
  });
  if (bindgen.exitCode !== 0) {
    throw new Error(
      "wasm-bindgen CLI not found. Install it with: cargo install wasm-bindgen-cli --version <version>",
    );
  }
  const cliVersion = bindgen.stdout.toString().trim().replace(/^wasm-bindgen\s+/, "");
  const lockedVersion = readLockedWasmBindgenVersion(root);
  if (lockedVersion && cliVersion !== lockedVersion) {
    throw new Error(
      `wasm-bindgen CLI version (${cliVersion}) does not match Cargo.lock (${lockedVersion}). Install the matching CLI: cargo install wasm-bindgen-cli --version ${lockedVersion} --locked`,
    );
  }
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(2)} MiB (${bytes.toLocaleString()} bytes)`;
  }
  return `${(bytes / 1024).toFixed(1)} KiB (${bytes.toLocaleString()} bytes)`;
}

function buildBundle(opts: CliOptions, project: WebProject): void {
  checkTools(project.root);

  const cargoArgs = [
    "cargo",
    "build",
    "--manifest-path",
    path.join(project.root, "Cargo.toml"),
    ...(project.standalone ? ["--lib"] : ["--example", "hexu_ui_web"]),
    "--target",
    "wasm32-unknown-unknown",
    "--locked",
  ];
  if (opts.release) {
    cargoArgs.push("--profile", "wasm-release");
  }
  console.log("[hexu-ui-web] Compiling full desktop hexu-ui for wasm32-unknown-unknown...");
  runOrThrow(cargoArgs, project.root);

  const profileDir = opts.release ? "wasm-release" : "debug";
  const targetDir = process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(project.root, "target");
  const wasmInput = path.join(targetDir, "wasm32-unknown-unknown", profileDir, ...(project.standalone ? [] : ["examples"]), "hexu_ui_web.wasm");
  if (!existsSync(wasmInput)) {
    throw new Error(`Expected compiled WASM file not found: ${wasmInput}`);
  }

  mkdirSync(opts.outDir, { recursive: true });
  console.log(`[hexu-ui-web] Running wasm-bindgen -> ${opts.outDir}`);
  runOrThrow(
    [
      "wasm-bindgen",
      "--target",
      "web",
      "--out-dir",
      opts.outDir,
      "--out-name",
      "hexu_ui_web",
      "--no-typescript",
      wasmInput,
    ],
    project.root,
  );

  const wasmOut = path.join(opts.outDir, "hexu_ui_web_bg.wasm");
  if (opts.release && opts.optimize && Bun.which("wasm-opt")) {
    console.log("[hexu-ui-web] Running wasm-opt -Oz...");
    runOrThrow(
      [
        "wasm-opt",
        "-Oz",
        "--strip-debug",
        "--strip-producers",
        "--enable-bulk-memory",
        "--enable-nontrapping-float-to-int",
        "--enable-sign-ext",
        wasmOut,
        "-o",
        wasmOut,
      ],
      project.root,
    );
  }

  copyFileSync(project.html, path.join(opts.outDir, "index.html"));

  const rawBytes = readFileSync(wasmOut);
  const gzippedBytes = Bun.gzipSync(rawBytes, { level: 9 });
  console.log(`[hexu-ui-web] Bundle ready in ${opts.outDir}`);
  console.log(`[hexu-ui-web]   hexu_ui_web_bg.wasm raw:     ${formatBytes(rawBytes.byteLength)}`);
  console.log(`[hexu-ui-web]   hexu_ui_web_bg.wasm gzipped: ${formatBytes(gzippedBytes.byteLength)}`);
}

function bundlePlugins(opts: CliOptions): void {
  const inventory = new Map<string, string>();
  for (const dir of opts.wasmPlugins) {
    const manifestFile = path.join(dir, "paseo-plugin.json");
    if (!lstatSync(manifestFile).isFile() || statSync(manifestFile).size > 16 * 1024) {
      throw new Error("Expected a regular plugin manifest of at most 16 KiB");
    }
    const manifest = JSON.parse(readFileSync(manifestFile, "utf8"));
    const { id, wasm } = manifest;
    if (typeof id !== "string" || !/^[a-z0-9][a-z0-9_-]*$/.test(id)
      || wasm?.abi !== 1 || typeof wasm.ui !== "string" || !/^[a-zA-Z0-9_-]+\.wasm$/.test(wasm.ui)) {
      throw new Error("Expected a plugin ID and a local ABI 1 Wasm client filename");
    }
    if (inventory.has(id)) throw new Error(`Plugin ${id} was supplied twice`);
    const file = path.join(dir, wasm.ui);
    const info = lstatSync(file);
    if (!info.isFile() || info.size > 512 * 1024) {
      throw new Error(`Plugin ${id} must be a regular Wasm file of at most 512 KiB`);
    }
    const asset = `plugin-${id}.wasm`;
    copyFileSync(file, path.join(opts.outDir, asset));
    inventory.set(id, asset);
  }
  writeFileSync(path.join(opts.outDir, "wasm-plugins.json"), JSON.stringify([...inventory]));
}

const MIME_TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
};

function toDaemonWsUrl(daemonUrl: string, reqUrl: URL): string {
  const target = new URL(daemonUrl);
  target.protocol = target.protocol === "https:" || target.protocol === "wss:" ? "wss:" : "ws:";
  target.pathname = reqUrl.pathname;
  target.search = reqUrl.search;
  return target.toString();
}

interface ProxySocketData {
  upstreamUrl: string;
  upstream?: WebSocket;
  pending: Array<string | Uint8Array>;
}

function serveBundle(opts: CliOptions): void {
  const rootDir = path.resolve(opts.outDir);
  const required = ["index.html", "hexu_ui_web.js", "hexu_ui_web_bg.wasm", "wasm-plugins.json"];
  const missing = required.filter((name) => !statSync(path.join(rootDir, name), { throwIfNoEntry: false })?.isFile());
  if (missing.length > 0) {
    throw new Error(`Incomplete browser bundle in ${rootDir}. Missing files: ${missing.join(", ")}. Run without --skip-build to rebuild it.`);
  }

  const server = Bun.serve<ProxySocketData>({
    hostname: opts.host,
    port: opts.port,
    fetch(req, srv) {
      const reqUrl = new URL(req.url);
      if (reqUrl.pathname === "/ws" && req.headers.get("upgrade")?.toLowerCase() === "websocket") {
        const origin = req.headers.get("origin");
        const bindHost = opts.host.includes(":") ? `[${opts.host}]` : opts.host;
        const allowedHosts = opts.host === "127.0.0.1" ? [bindHost, "localhost"] : [bindHost];
        if (origin !== reqUrl.origin || !allowedHosts.includes(reqUrl.hostname)) {
          return new Response("Origin not allowed", { status: 403 });
        }
        const upstreamUrl = toDaemonWsUrl(opts.daemonUrl, reqUrl);
        const upgraded = srv.upgrade(req, {
          data: { upstreamUrl, pending: [] },
        });
        if (upgraded) {
          return undefined;
        }
        return new Response("WebSocket upgrade failed", { status: 400 });
      }

      const relPath = reqUrl.pathname === "/" ? "index.html" : reqUrl.pathname.replace(/^\/+/, "");
      const candidate = path.resolve(rootDir, relPath);
      if (!candidate.startsWith(rootDir + path.sep) && candidate !== rootDir) {
        return new Response("Forbidden", { status: 403 });
      }
      if (!existsSync(candidate) || !statSync(candidate).isFile()) {
        return new Response("Not Found", { status: 404 });
      }
      const ext = path.extname(candidate).toLowerCase();
      const contentType = MIME_TYPES[ext] ?? "application/octet-stream";
      return new Response(Bun.file(candidate), {
        headers: {
          "Content-Type": contentType,
          "Cache-Control": "no-cache",
        },
      });
    },
    websocket: {
      open(ws) {
        let upstream: WebSocket;
        try {
          upstream = new WebSocket(ws.data.upstreamUrl);
        } catch {
          ws.close(1011, "Daemon connection failed");
          return;
        }
        upstream.binaryType = "arraybuffer";
        ws.data.upstream = upstream;

        upstream.addEventListener("open", () => {
          for (const queued of ws.data.pending) {
            upstream.send(queued);
          }
          ws.data.pending = [];
        });
        upstream.addEventListener("message", (event) => {
          if (typeof event.data === "string") {
            ws.sendText(event.data);
          } else if (event.data instanceof ArrayBuffer) {
            ws.sendBinary(new Uint8Array(event.data));
          }
        });
        upstream.addEventListener("close", (event) => {
          ws.close(event.code === 1006 ? 1011 : event.code || 1000, event.reason || "");
        });
        upstream.addEventListener("error", () => {
          ws.close(1011, "Daemon connection failed");
        });
      },
      message(ws, message) {
        const upstream = ws.data.upstream;
        if (!upstream) return;
        const payload = typeof message === "string" ? message : new Uint8Array(message);
        if (upstream.readyState === WebSocket.OPEN) {
          upstream.send(payload);
        } else if (upstream.readyState === WebSocket.CONNECTING) {
          ws.data.pending.push(payload);
        }
      },
      close(ws, code, reason) {
        const upstream = ws.data.upstream;
        if (upstream && upstream.readyState <= WebSocket.OPEN) {
          upstream.close(code === 1000 || code >= 3000 ? code : 1000, reason || "");
        }
      },
    },
  });

  console.log(`[hexu-ui-web] Serving ${server.url}`);
}

export function runWeb(project: WebProject = UI_PROJECT): void {
  const options = parseArgs(process.argv.slice(2), project.root);
  if (!options.skipBuild) {
    buildBundle(options, project);
  }
  if (!options.skipBuild || options.wasmPlugins.length) {
    bundlePlugins(options);
  }
  if (options.serve) {
    serveBundle(options);
  }
}

if (import.meta.main) runWeb();
