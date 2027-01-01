// Drives a hexu-ui with the `bench` feature through a session: 320 agents of hexu-ui-session-daemon.ts, a long
// conversation and a diff. Prints what the frames of each part cost. It has a home, an X server and no
// sound of its own. Needs Xvfb and a Vulkan driver, which can be Mesa's for the CPU.
// usage: hexu-ui-session.ts <hexu-ui> [HEXU_UI_SCRIPT]
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

/** Captures process metadata and thread stacks before killing a timed-out hexu-ui process. */
export function dumpTimeoutDiagnostics(
  pid: number,
  elapsedSec: string,
  lastProgress: string,
  write: (text: string) => void = (text) => process.stderr.write(text),
): void {
  const lines: string[] = [
    `[hexu-ui-session] timeout after ${elapsedSec}s (pid=${pid}, last progress: ${lastProgress || "none"})`,
  ];
  if (process.platform === "linux") {
    try {
      lines.push(`[hexu-ui-session] exe: ${readlinkSync(`/proc/${pid}/exe`)}`);
    } catch (err) {
      lines.push(`[hexu-ui-session] exe: unavailable (${String(err)})`);
    }
    try {
      const cmdline = readFileSync(`/proc/${pid}/cmdline`, "utf8").replaceAll("\0", " ").trim();
      lines.push(`[hexu-ui-session] cmdline: ${cmdline}`);
    } catch (err) {
      lines.push(`[hexu-ui-session] cmdline: unavailable (${String(err)})`);
    }
    try {
      const status = readFileSync(`/proc/${pid}/status`, "utf8")
        .split("\n")
        .filter((line) => /^(Name|State|Pid|PPid|Threads|VmRSS):/.test(line));
      if (status.length) lines.push(`[hexu-ui-session] status:\n${status.join("\n")}`);
    } catch (err) {
      lines.push(`[hexu-ui-session] status: unavailable (${String(err)})`);
    }

    let gdbOk = false;
    const gdb = Bun.which("gdb");
    if (gdb) {
      try {
        const res = Bun.spawnSync(
          [gdb, "-batch", "-ex", "set pagination off", "-ex", "thread apply all bt", "-p", String(pid)],
          { stdout: "pipe", stderr: "pipe", timeout: 15_000 },
        );
        const out = new TextDecoder().decode(res.stdout).trim();
        const err = new TextDecoder().decode(res.stderr).trim();
        if (res.success && out) {
          gdbOk = true;
          lines.push(`[hexu-ui-session] gdb thread apply all bt:\n${out}`);
        } else {
          lines.push(`[hexu-ui-session] gdb failed (exit=${res.exitCode ?? res.signalCode}): ${err || out || "no output"}`);
        }
      } catch (err) {
        lines.push(`[hexu-ui-session] gdb error: ${String(err)}`);
      }
    }

    if (!gdbOk) {
      try {
        const tasks = readdirSync(`/proc/${pid}/task`).sort((a, b) => Number(a) - Number(b));
        const taskLines: string[] = [];
        for (const tid of tasks) {
          const base = `/proc/${pid}/task/${tid}`;
          const safeRead = (file: string) => {
            try {
              return readFileSync(`${base}/${file}`, "utf8").trim();
            } catch {
              return "";
            }
          };
          const comm = safeRead("comm") || "?";
          const wchan = safeRead("wchan") || "?";
          const state =
            safeRead("status")
              .split("\n")
              .find((line) => line.startsWith("State:")) ?? "";
          const stack = safeRead("stack");
          taskLines.push(`tid=${tid} comm=${comm} ${state} wchan=${wchan}`.trim());
          if (stack) taskLines.push(stack);
        }
        if (taskLines.length) lines.push(`[hexu-ui-session] /proc/${pid}/task stacks:\n${taskLines.join("\n")}`);
      } catch (err) {
        lines.push(`[hexu-ui-session] /proc/${pid}/task unavailable (${String(err)})`);
      }
    }
  }
  write(`${lines.join("\n")}\n`);
}

if (import.meta.main) {
const [bin, script = "warm=16,idle=5,hover=8,scroll=8,sidebar=8,click_composer=1,type=8"] = Bun.argv.slice(2);
if (!bin) {
  console.error("usage: hexu-ui-session.ts <hexu-ui> [script]");
  process.exit(2);
}
const work = mkdtempSync(join(tmpdir(), "hexu-ui-session-"));
const dir = (name: string) => {
  mkdirSync(join(work, name), { recursive: true, mode: 0o700 });
  return join(work, name);
};
const [width, height] = [2419, 1623];
const running: Bun.Subprocess[] = [];
try {
  // The first project has changes for the explorer to show.
  const code = dir("code");
  for (let i = 0; i < 20; i++) dir(`code/project-${i}/src`);
  const project = join(code, "project-0");
  const parts = (line: (i: number) => string) => {
    for (let f = 0; f < 12; f++) {
      const text = Array.from(
        { length: 300 },
        (_, i) => `fn line_${i}() -> usize { ${line(i)} } // part ${f}\n`,
      );
      writeFileSync(join(project, `src/part_${f}.rs`), text.join(""));
    }
  };
  const who = ["-c", "user.name=x", "-c", "user.email=x@x"];
  const git = (...args: string[]) => {
    const { success, stderr } = Bun.spawnSync(["git", ...who, ...args], {
      cwd: project,
      env: { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null" },
    });
    if (!success) throw new Error(`git ${args[0]}: ${stderr}`);
  };
  parts((i) => `${i} * 2`);
  git("init", "-q");
  git("add", ".");
  git("commit", "-qm", "a");
  parts((i) => `${i} * ${i % 9 ? 2 : 3}`);

  const daemon = Bun.spawn([process.execPath, join(import.meta.dir, "hexu-ui-session-daemon.ts")], {
    env: { ...process.env, ROOT: code, PORT: "0", PACE: "100" },
    stdout: "pipe",
  });
  running.push(daemon);
  const { value } = await daemon.stdout.getReader().read();
  const url = `ws://127.0.0.1:${new TextDecoder().decode(value).trim()}/ws`;

  const xvfb = Bun.spawn(
    ["Xvfb", "-displayfd", "1", "-screen", "0", `${width}x${height}x24`, "-nolisten", "tcp"],
    { stdout: "pipe", stderr: "ignore" },
  );
  running.push(xvfb);
  const display = new TextDecoder().decode((await xvfb.stdout.getReader().read()).value).trim();

  // Nothing else of this environment: hexu-ui follows the folders and the daemon it names.
  const passed = ["PATH", "LLVM_PROFILE_FILE", "VK_DRIVER_FILES", "VK_ICD_FILENAMES"];
  const env = {
    ...Object.fromEntries(passed.flatMap((name) => (process.env[name] ? [[name, process.env[name]]] : []))),
    HOME: work,
    DISPLAY: `:${display}`,
    HEXU_UI_SCRIPT: script,
    HEXU_UI_SCRIPT_PROGRESS: "1",
    HEXU_HOME: dir("hexu"),
    XDG_CONFIG_HOME: dir("config"),
    XDG_STATE_HOME: dir("state"),
    XDG_CACHE_HOME: dir("cache"),
    XDG_DATA_HOME: dir("data"),
    XDG_RUNTIME_DIR: dir("run"),
    PULSE_SERVER: "none",
    PIPEWIRE_REMOTE: "none",
    DBUS_SESSION_BUS_ADDRESS: "unix:path=/nonexistent",
  };
  const store = (path: string, value: unknown) => writeFileSync(join(work, path), JSON.stringify(value));
  dir("config/hexu-ui");
  dir("state/hexu-ui");
  store("config/hexu-ui/config.json", {
    theme: "light",
    daemonUrl: url,
    density: "compact",
    nestedWorkspaces: true,
    showFpsHud: true,
    showCpuUse: true,
    downloadUpdates: false,
    restartOnUpdate: false,
    timelineTasks: { enabled: true },
  });
  store("state/hexu-ui/session.json", {
    window: { size: [width, height], maximized: false, fullscreen: false, focused: true, zoom: 1 },
    daemonUrl: url,
    view: "Conversation",
    yoloMode: true,
    sidebar: { shown: true, width: 311, grouping: "ByProject", collapsed: [], pinned: [], filter: "" },
    explorer: { shown: true, width: 512, tab: "Changes", cwd: project, diffMode: "Split" },
    sidebarSections: [false, false, true],
    tabs: Array.from({ length: 79 }, (_, i) => `a${i}`),
    selected: "a0",
    selectedWorkspace: "ws-0",
  });
  const seconds = script.split(",").reduce((sum, part) => sum + Number(part.split("=")[1]), 0);
  const timeoutOverride = Number(process.env.HEXU_UI_SESSION_TIMEOUT_SECS);
  const timeoutMs =
    Number.isFinite(timeoutOverride) && timeoutOverride > 0
      ? timeoutOverride * 1000
      : (seconds * 6 + 120) * 1000;
  const startedAt = Date.now();
  const app = Bun.spawn([resolve(bin), "--url", url], {
    cwd: "/",
    env,
    stdout: "pipe",
    stderr: "pipe",
  });
  running.push(app);
  let lastProgress = "";
  let timedOut = false;
  let killTimer: ReturnType<typeof setTimeout> | undefined;
  const watchdog = setTimeout(() => {
    timedOut = true;
    const elapsed = ((Date.now() - startedAt) / 1000).toFixed(1);
    dumpTimeoutDiagnostics(app.pid, elapsed, lastProgress);
    app.kill("SIGTERM");
    killTimer = setTimeout(() => app.kill("SIGKILL"), 5_000);
  }, timeoutMs);
  const stderrDone = (async () => {
    const decoder = new TextDecoder();
    let carry = "";
    for await (const chunk of app.stderr) {
      process.stderr.write(chunk);
      carry += decoder.decode(chunk, { stream: true });
      const lines = carry.split("\n");
      carry = lines.pop() ?? "";
      for (const line of lines) {
        if (line.startsWith("hexu-ui-script:")) lastProgress = line;
      }
    }
    carry += decoder.decode();
    if (carry.startsWith("hexu-ui-script:")) lastProgress = carry;
  })();
  const [out, exitCode] = await Promise.all([new Response(app.stdout).text(), app.exited]);
  clearTimeout(watchdog);
  if (killTimer) clearTimeout(killTimer);
  await stderrDone;
  if (exitCode !== 0 || timedOut) {
    const elapsed = ((Date.now() - startedAt) / 1000).toFixed(1);
    const reason = timedOut ? `timeout (${app.exitCode ?? app.signalCode})` : String(app.exitCode ?? app.signalCode);
    throw new Error(
      `hexu-ui ended with ${reason} after ${elapsed}s (last progress: ${lastProgress || "none"})`,
    );
  }
  const missing = JSON.parse(out).filter((part: { frames: number }) => part.frames === 0);
  if (missing.length) throw new Error(`no frames in ${missing.map((part: { part: string }) => part.part)}`);
  console.log(out);
} finally {
  for (const process of running.reverse()) process.kill();
  await Promise.all(running.map((process) => process.exited));
  rmSync(work, { recursive: true, force: true });
}
}
