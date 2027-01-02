// Real Linux X11 OS driver using xdotool, wmctrl, xclip, and ImageMagick/scrot.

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

function mapKeyName(key: string): string {
  const k = key.toLowerCase();
  const table: Record<string, string> = {
    ctrl: "ctrl",
    shift: "shift",
    alt: "alt",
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

export class LinuxX11Driver implements OsDriver {
  readonly kind = "linux-x11" as const;

  constructor(private readonly display: string) {}

  private env(): Record<string, string> {
    return { DISPLAY: this.display };
  }

  private windowId(pid: number): string | null {
    const r = runCmd(["xdotool", "search", "--sync", "--onlyvisible", "--pid", String(pid)], this.env());
    if (!r.ok || !r.stdout) return null;
    return r.stdout.split("\n").find((line) => /^\d+$/.test(line.trim())) ?? null;
  }

  private windowOrigin(winId: string): { x: number; y: number } {
    const r = runCmd(["xdotool", "getwindowgeometry", "--shell", winId], this.env());
    let x = 0;
    let y = 0;
    for (const line of r.stdout.split("\n")) {
      if (line.startsWith("X=")) x = Number(line.slice(2));
      if (line.startsWith("Y=")) y = Number(line.slice(2));
    }
    return { x, y };
  }

  async focusApp(pid: number): Promise<void> {
    const wid = this.windowId(pid);
    if (wid) {
      runCmd(["xdotool", "windowactivate", "--sync", wid], this.env());
      runCmd(["xdotool", "windowfocus", "--sync", wid], this.env());
    }
    await Bun.sleep(100);
  }

  async clickWindowPoint(
    pid: number,
    localX: number,
    localY: number,
    scale: number,
    button: "left" | "right" = "left",
  ): Promise<void> {
    const wid = this.windowId(pid);
    const px = Math.round(localX * scale);
    const py = Math.round(localY * scale);
    const btn = button === "right" ? "3" : "1";
    if (wid) {
      const origin = this.windowOrigin(wid);
      runCmd(["xdotool", "mousemove", "--sync", String(origin.x + px), String(origin.y + py)], this.env());
    } else {
      runCmd(["xdotool", "mousemove", "--sync", String(px), String(py)], this.env());
    }
    await Bun.sleep(50);
    runCmd(["xdotool", "click", btn], this.env());
    await Bun.sleep(80);
  }

  async dragWindowPoints(
    pid: number,
    fromX: number,
    fromY: number,
    toX: number,
    toY: number,
    scale: number,
  ): Promise<void> {
    const wid = this.windowId(pid);
    const origin = wid ? this.windowOrigin(wid) : { x: 0, y: 0 };
    const sx = origin.x + Math.round(fromX * scale);
    const sy = origin.y + Math.round(fromY * scale);
    const ex = origin.x + Math.round(toX * scale);
    const ey = origin.y + Math.round(toY * scale);
    runCmd(["xdotool", "mousemove", "--sync", String(sx), String(sy)], this.env());
    await Bun.sleep(40);
    runCmd(["xdotool", "mousedown", "1"], this.env());
    for (let i = 1; i <= 8; i++) {
      const ix = Math.round(sx + ((ex - sx) * i) / 8);
      const iy = Math.round(sy + ((ey - sy) * i) / 8);
      runCmd(["xdotool", "mousemove", "--sync", String(ix), String(iy)], this.env());
      await Bun.sleep(20);
    }
    runCmd(["xdotool", "mouseup", "1"], this.env());
    await Bun.sleep(80);
  }

  async scrollWindowPoint(
    pid: number,
    localX: number,
    localY: number,
    scale: number,
    deltaSteps: number,
  ): Promise<void> {
    const wid = this.windowId(pid);
    const origin = wid ? this.windowOrigin(wid) : { x: 0, y: 0 };
    runCmd(
      ["xdotool", "mousemove", "--sync", String(origin.x + Math.round(localX * scale)), String(origin.y + Math.round(localY * scale))],
      this.env(),
    );
    const btn = deltaSteps > 0 ? "5" : "4";
    const count = Math.max(1, Math.abs(Math.round(deltaSteps)));
    runCmd(["xdotool", "click", "--repeat", String(count), "--delay", "25", btn], this.env());
    await Bun.sleep(80);
  }

  async typeText(text: string): Promise<void> {
    runCmd(["xdotool", "type", "--clearmodifiers", "--delay", "18", "--", text], this.env());
    await Bun.sleep(80);
  }

  async keyChord(chord: string): Promise<void> {
    const mapped = chord.split("+").map(mapKeyName).join("+");
    runCmd(["xdotool", "key", "--clearmodifiers", "--delay", "25", mapped], this.env());
    await Bun.sleep(100);
  }

  async setClipboardText(text: string): Promise<void> {
    // Spawn xclip detached so it stays alive to serve X11 SelectionRequest events
    const proc = Bun.spawn(["xclip", "-selection", "clipboard", "-in"], {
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
    const r = runCmd(["xclip", "-selection", "clipboard", "-out"], this.env());
    return r.stdout;
  }

  async setClipboardImagePng(pngPath: string): Promise<void> {
    Bun.spawn(["xclip", "-selection", "clipboard", "-t", "image/png", "-i", pngPath], {
      env: { ...process.env, ...this.env() },
      stdout: "ignore",
      stderr: "ignore",
    });
    await Bun.sleep(120);
  }

  async resizeWindow(pid: number, width: number, height: number): Promise<void> {
    const wid = this.windowId(pid);
    if (wid) {
      runCmd(["xdotool", "windowsize", "--sync", wid, String(width), String(height)], this.env());
    }
    await Bun.sleep(150);
  }

  async maximizeWindow(pid: number): Promise<void> {
    const wid = this.windowId(pid);
    if (wid && Bun.which("wmctrl")) {
      runCmd(["wmctrl", "-i", "-r", wid, "-b", "add,maximized_vert,maximized_horz"], this.env());
    }
    await Bun.sleep(150);
  }

  async restoreWindow(pid: number): Promise<void> {
    const wid = this.windowId(pid);
    if (wid && Bun.which("wmctrl")) {
      runCmd(["wmctrl", "-i", "-r", wid, "-b", "remove,maximized_vert,maximized_horz"], this.env());
    }
    await Bun.sleep(150);
  }

  async captureOsScreenshot(outPngPath: string): Promise<{ exists: boolean; bytes: number }> {
    if (Bun.which("import")) {
      runCmd(["import", "-window", "root", outPngPath], this.env());
    } else if (Bun.which("scrot")) {
      runCmd(["scrot", "-o", outPngPath], this.env());
    }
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
