// Real Linux Wayland OS driver using headless Sway (swaymsg), wtype, wl-clipboard, and grim.

import { existsSync, statSync } from "node:fs";
import type { OsDriver } from "./types.ts";

function runCmd(cmd: string[], env?: Record<string, string | undefined>): { ok: boolean; stdout: string; stderr: string } {
  const res = Bun.spawnSync(cmd, {
    env: { ...process.env, ...env },
    stdout: "pipe",
    stderr: "pipe",
  });
  return {
    ok: res.success,
    stdout: new TextDecoder().decode(res.stdout).trim(),
    stderr: new TextDecoder().decode(res.stderr).trim(),
  };
}

interface SwayRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

function findNodeByPid(node: Record<string, unknown>, pid: number): Record<string, unknown> | null {
  if (node.pid === pid) return node;
  for (const key of ["nodes", "floating_nodes"]) {
    const arr = node[key];
    if (Array.isArray(arr)) {
      for (const child of arr) {
        const hit = findNodeByPid(child as Record<string, unknown>, pid);
        if (hit) return hit;
      }
    }
  }
  return null;
}

function mapWtypeKey(key: string): string {
  const k = key.toLowerCase();
  const table: Record<string, string> = {
    return: "Return",
    enter: "Return",
    escape: "Escape",
    esc: "Escape",
    tab: "Tab",
    backspace: "BackSpace",
    delete: "Delete",
    up: "Up",
    down: "Down",
    left: "Left",
    right: "Right",
    space: "space",
    backslash: "backslash",
    comma: "comma",
    backtick: "grave",
    grave: "grave",
    openbracket: "bracketleft",
    closebracket: "bracketright",
  };
  return table[k] ?? key;
}

function mapWtypeChar(ch: string): { shift: boolean; sym: string } | null {
  if (ch >= "a" && ch <= "z") return { shift: false, sym: ch };
  if (ch >= "A" && ch <= "Z") return { shift: true, sym: ch.toLowerCase() };
  if (ch >= "0" && ch <= "9") return { shift: false, sym: ch };
  const plain: Record<string, string> = {
    " ": "space",
    "-": "minus",
    "=": "equal",
    "[": "bracketleft",
    "]": "bracketright",
    ";": "semicolon",
    "'": "apostrophe",
    ",": "comma",
    ".": "period",
    "/": "slash",
    "\\": "backslash",
    "`": "grave",
    "\n": "Return",
    "\t": "Tab",
  };
  if (plain[ch]) return { shift: false, sym: plain[ch] };
  const shifted: Record<string, string> = {
    "!": "exclam",
    "@": "at",
    "#": "numbersign",
    "$": "dollar",
    "%": "percent",
    "^": "asciicircum",
    "&": "ampersand",
    "*": "asterisk",
    "(": "parenleft",
    ")": "parenright",
    "_": "underscore",
    "+": "plus",
    "{": "braceleft",
    "}": "braceright",
    ":": "colon",
    '"': "quotedbl",
    "<": "less",
    ">": "greater",
    "?": "question",
    "|": "bar",
    "~": "asciitilde",
  };
  if (shifted[ch]) return { shift: true, sym: shifted[ch] };
  return null;
}

export class LinuxWaylandDriver implements OsDriver {
  readonly kind = "linux-wayland" as const;

  constructor(
    private readonly waylandDisplay: string,
    private readonly swaySock: string,
    private readonly xdgRuntimeDir: string,
  ) {}

  private env(): Record<string, string> {
    return {
      WAYLAND_DISPLAY: this.waylandDisplay,
      SWAYSOCK: this.swaySock,
      XDG_RUNTIME_DIR: this.xdgRuntimeDir,
    };
  }

  private sway(cmd: string): { ok: boolean; stdout: string; stderr: string } {
    return runCmd(["swaymsg", "-s", this.swaySock, cmd], this.env());
  }

  private windowRect(pid: number): SwayRect {
    const r = runCmd(["swaymsg", "-s", this.swaySock, "-t", "get_tree"], this.env());
    if (r.ok && r.stdout) {
      try {
        const tree = JSON.parse(r.stdout) as Record<string, unknown>;
        const node = findNodeByPid(tree, pid);
        if (node && node.rect && typeof node.rect === "object") {
          return node.rect as SwayRect;
        }
      } catch {
        // ignore parse failure
      }
    }
    return { x: 0, y: 0, width: 1280, height: 820 };
  }

  async focusApp(pid: number): Promise<void> {
    this.sway(`[pid=${pid}] focus`);
    await Bun.sleep(100);
  }

  async clickWindowPoint(
    pid: number,
    localX: number,
    localY: number,
    _scale: number,
    button: "left" | "right" = "left",
  ): Promise<void> {
    const rect = this.windowRect(pid);
    const gx = Math.round(rect.x + localX);
    const gy = Math.round(rect.y + localY);
    const btn = button === "right" ? "button3" : "button1";
    this.sway(`seat seat0 cursor set ${gx} ${gy}`);
    await Bun.sleep(40);
    this.sway(`seat seat0 cursor press ${btn}`);
    await Bun.sleep(40);
    this.sway(`seat seat0 cursor release ${btn}`);
    await Bun.sleep(80);
  }

  async dragWindowPoints(
    pid: number,
    fromX: number,
    fromY: number,
    toX: number,
    toY: number,
    _scale: number,
  ): Promise<void> {
    const rect = this.windowRect(pid);
    const sx = Math.round(rect.x + fromX);
    const sy = Math.round(rect.y + fromY);
    const ex = Math.round(rect.x + toX);
    const ey = Math.round(rect.y + toY);
    this.sway(`seat seat0 cursor set ${sx} ${sy}`);
    await Bun.sleep(40);
    this.sway("seat seat0 cursor press button1");
    for (let i = 1; i <= 8; i++) {
      const ix = Math.round(sx + ((ex - sx) * i) / 8);
      const iy = Math.round(sy + ((ey - sy) * i) / 8);
      this.sway(`seat seat0 cursor set ${ix} ${iy}`);
      await Bun.sleep(20);
    }
    this.sway("seat seat0 cursor release button1");
    await Bun.sleep(80);
  }

  async scrollWindowPoint(
    pid: number,
    localX: number,
    localY: number,
    _scale: number,
    deltaSteps: number,
  ): Promise<void> {
    const rect = this.windowRect(pid);
    const gx = Math.round(rect.x + localX);
    const gy = Math.round(rect.y + localY);
    this.sway(`seat seat0 cursor set ${gx} ${gy}`);
    const btn = deltaSteps > 0 ? "button5" : "button4";
    const count = Math.max(1, Math.abs(Math.round(deltaSteps)));
    for (let i = 0; i < count; i++) {
      this.sway(`seat seat0 cursor press ${btn}`);
      this.sway(`seat seat0 cursor release ${btn}`);
      await Bun.sleep(25);
    }
    await Bun.sleep(60);
  }

  async typeText(text: string): Promise<void> {
    if (!text) return;
    // Wait 60ms after virtual keyboard creation so Sway + winit process the keymap before text arrives.
    // Pass text directly to wtype (without `--`, which wtype rejects as an unknown flag).
    if (text.startsWith("-")) {
      runCmd(["wtype", "-s", "60", "-d", "15", "-k", "minus", text.slice(1)], this.env());
    } else {
      runCmd(["wtype", "-s", "60", "-d", "15", text], this.env());
    }
    await Bun.sleep(120);
  }

  async keyChord(chord: string): Promise<void> {
    const parts = chord.split("+");
    const mods: string[] = [];
    let key = "";
    for (const part of parts) {
      const lower = part.toLowerCase();
      if (lower === "ctrl" || lower === "shift" || lower === "alt") {
        mods.push(lower);
      } else {
        key = mapWtypeKey(part);
      }
    }
    const args: string[] = [];
    for (const m of mods) args.push("-M", m);
    if (key) {
      if (key.length === 1 && /^[a-z0-9]$/i.test(key) && mods.length > 0) {
        args.push("-k", key.toLowerCase());
      } else {
        args.push("-k", key);
      }
    }
    for (const m of [...mods].reverse()) args.push("-m", m);
    // Keep the virtual keyboard alive briefly before and after the key event so Sway/winit
    // always finish loading the synthetic keymap and delivering the press/release.
    runCmd(["wtype", "-s", "60", "-d", "20", ...args, "-s", "30"], this.env());
    await Bun.sleep(120);
  }

  async setClipboardText(text: string): Promise<void> {
    const proc = Bun.spawn(["wl-copy", "--type", "text/plain"], {
      env: { ...process.env, ...this.env() },
      stdin: "pipe",
      stdout: "ignore",
      stderr: "ignore",
    });
    proc.stdin.write(new TextEncoder().encode(text));
    proc.stdin.end();
    await Bun.sleep(100);
  }

  async getClipboardText(): Promise<string> {
    const r = runCmd(["wl-paste", "--no-newline"], this.env());
    return r.stdout;
  }

  async setClipboardImagePng(pngPath: string): Promise<void> {
    const data = await Bun.file(pngPath).arrayBuffer();
    const proc = Bun.spawn(["wl-copy", "--type", "image/png"], {
      env: { ...process.env, ...this.env() },
      stdin: "pipe",
      stdout: "ignore",
      stderr: "ignore",
    });
    proc.stdin.write(new Uint8Array(data));
    proc.stdin.end();
    await Bun.sleep(120);
  }

  async resizeWindow(pid: number, width: number, height: number): Promise<void> {
    this.sway(`[pid=${pid}] floating enable, resize set width ${width} px height ${height} px, move position center`);
    await Bun.sleep(150);
  }

  async maximizeWindow(pid: number): Promise<void> {
    this.sway(`[pid=${pid}] fullscreen enable`);
    await Bun.sleep(150);
  }

  async restoreWindow(pid: number): Promise<void> {
    this.sway(`[pid=${pid}] fullscreen disable`);
    await Bun.sleep(150);
  }

  async captureOsScreenshot(outPngPath: string): Promise<{ exists: boolean; bytes: number }> {
    runCmd(["grim", outPngPath], this.env());
    const ok = existsSync(outPngPath);
    return { exists: ok, bytes: ok ? statSync(outPngPath).size : 0 };
  }

  async countRunningHexuUi(): Promise<number> {
    const r = runCmd(["pgrep", "-x", "hexu-ui"]);
    if (!r.ok || !r.stdout) return 0;
    return r.stdout.split("\n").filter((l) => l.trim().length > 0).length;
  }

  async checkCrashDumps(_sinceMs: number): Promise<string[]> {
    const r = runCmd(["sh", "-c", "ls -1 /tmp/core* /var/crash/*hexu-ui* 2>/dev/null || true"]);
    return r.stdout ? r.stdout.split("\n").filter(Boolean) : [];
  }
}
