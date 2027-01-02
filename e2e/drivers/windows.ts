// Real Windows 11 OS driver using PowerShell + Win32 P/Invoke (SendInput, User32, Clipboard, GDI+).

import { existsSync, statSync } from "node:fs";
import type { OsDriver } from "./types.ts";

const WIN32_CS = `
using System;
using System.Runtime.InteropServices;

public static class HexuWin32 {
    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X; public int Y; }

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT {
        public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT {
        public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Explicit)]
    public struct INPUTUNION {
        [FieldOffset(0)] public MOUSEINPUT mi;
        [FieldOffset(0)] public KEYBDINPUT ki;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT {
        public uint type;
        public INPUTUNION u;
    }

    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT lpPoint);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int nIndex);

    public static void MouseMoveAbs(int x, int y) {
        int sw = Math.Max(1, GetSystemMetrics(0));
        int sh = Math.Max(1, GetSystemMetrics(1));
        int ax = (int)Math.Round(x * 65535.0 / Math.Max(1, sw - 1));
        int ay = (int)Math.Round(y * 65535.0 / Math.Max(1, sh - 1));
        INPUT[] inp = new INPUT[1];
        inp[0].type = 0;
        inp[0].u.mi.dx = ax;
        inp[0].u.mi.dy = ay;
        inp[0].u.mi.dwFlags = 0x8001; // ABSOLUTE | MOVE
        SendInput(1, inp, Marshal.SizeOf(typeof(INPUT)));
    }

    public static void MouseFlag(uint flags, uint data) {
        INPUT[] inp = new INPUT[1];
        inp[0].type = 0;
        inp[0].u.mi.mouseData = data;
        inp[0].u.mi.dwFlags = flags;
        SendInput(1, inp, Marshal.SizeOf(typeof(INPUT)));
    }

    public static void KeyVk(ushort vk, bool up) {
        INPUT[] inp = new INPUT[1];
        inp[0].type = 1;
        inp[0].u.ki.wVk = vk;
        inp[0].u.ki.dwFlags = up ? 2u : 0u;
        SendInput(1, inp, Marshal.SizeOf(typeof(INPUT)));
    }

    public static void TypeUnicode(string text) {
        foreach (char c in text) {
            INPUT[] inp = new INPUT[2];
            inp[0].type = 1;
            inp[0].u.ki.wScan = (ushort)c;
            inp[0].u.ki.dwFlags = 4u; // KEYEVENTF_UNICODE
            inp[1].type = 1;
            inp[1].u.ki.wScan = (ushort)c;
            inp[1].u.ki.dwFlags = 6u; // KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            SendInput(2, inp, Marshal.SizeOf(typeof(INPUT)));
            System.Threading.Thread.Sleep(10);
        }
    }
}
`;

function ps(script: string): { ok: boolean; stdout: string; stderr: string } {
  const encoded = Buffer.from(script, "utf16le").toString("base64");
  const res = Bun.spawnSync(
    ["powershell.exe", "-NoProfile", "-NonInteractive", "-STA", "-EncodedCommand", encoded],
    { stdout: "pipe", stderr: "pipe" },
  );
  return {
    ok: res.success,
    stdout: new TextDecoder().decode(res.stdout).trim(),
    stderr: new TextDecoder().decode(res.stderr).trim(),
  };
}

function mapVk(key: string): number {
  const k = key.toLowerCase();
  const table: Record<string, number> = {
    ctrl: 0x11,
    shift: 0x10,
    alt: 0x12,
    return: 0x0d,
    enter: 0x0d,
    escape: 0x1b,
    esc: 0x1b,
    tab: 0x09,
    backspace: 0x08,
    delete: 0x2e,
    up: 0x26,
    down: 0x28,
    left: 0x25,
    right: 0x27,
    space: 0x20,
    backslash: 0xdc,
    comma: 0xbc,
    backtick: 0xc0,
    grave: 0xc0,
    openbracket: 0xdb,
    closebracket: 0xdd,
  };
  if (table[k] !== undefined) return table[k];
  if (k.length === 1) {
    const ch = k.toUpperCase().charCodeAt(0);
    if ((ch >= 0x30 && ch <= 0x39) || (ch >= 0x41 && ch <= 0x5a)) return ch;
  }
  throw new Error(`Unsupported Windows VK key: ${key}`);
}

export class WindowsDriver implements OsDriver {
  readonly kind = "windows" as const;

  private runWin32(body: string): string {
    const script = `Add-Type -TypeDefinition @'\n${WIN32_CS}\n'@\n${body}`;
    const r = ps(script);
    if (!r.ok && r.stderr) {
      throw new Error(`Win32 PowerShell error: ${r.stderr}`);
    }
    return r.stdout;
  }

  async focusApp(pid: number): Promise<void> {
    this.runWin32(`
$p = Get-Process -Id ${pid} -ErrorAction SilentlyContinue
if ($p -and $p.MainWindowHandle -ne 0) {
  [HexuWin32]::ShowWindow($p.MainWindowHandle, 9) | Out-Null
  [HexuWin32]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
}
`);
    await Bun.sleep(100);
  }

  async clickWindowPoint(
    pid: number,
    localX: number,
    localY: number,
    scale: number,
    button: "left" | "right" = "left",
  ): Promise<void> {
    const px = Math.round(localX * scale);
    const py = Math.round(localY * scale);
    const downFlag = button === "right" ? "0x0008" : "0x0002";
    const upFlag = button === "right" ? "0x0010" : "0x0004";
    this.runWin32(`
$p = Get-Process -Id ${pid}
$pt = New-Object HexuWin32+POINT
$pt.X = ${px}; $pt.Y = ${py}
[HexuWin32]::ClientToScreen($p.MainWindowHandle, [ref]$pt) | Out-Null
[HexuWin32]::MouseMoveAbs($pt.X, $pt.Y)
Start-Sleep -Milliseconds 40
[HexuWin32]::MouseFlag(${downFlag}, 0)
Start-Sleep -Milliseconds 40
[HexuWin32]::MouseFlag(${upFlag}, 0)
`);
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
    const sx = Math.round(fromX * scale);
    const sy = Math.round(fromY * scale);
    const ex = Math.round(toX * scale);
    const ey = Math.round(toY * scale);
    this.runWin32(`
$p = Get-Process -Id ${pid}
$p1 = New-Object HexuWin32+POINT; $p1.X = ${sx}; $p1.Y = ${sy}
$p2 = New-Object HexuWin32+POINT; $p2.X = ${ex}; $p2.Y = ${ey}
[HexuWin32]::ClientToScreen($p.MainWindowHandle, [ref]$p1) | Out-Null
[HexuWin32]::ClientToScreen($p.MainWindowHandle, [ref]$p2) | Out-Null
[HexuWin32]::MouseMoveAbs($p1.X, $p1.Y)
Start-Sleep -Milliseconds 40
[HexuWin32]::MouseFlag(0x0002, 0)
for ($i = 1; $i -le 8; $i++) {
  $ix = [int]([Math]::Round($p1.X + ($p2.X - $p1.X) * $i / 8.0))
  $iy = [int]([Math]::Round($p1.Y + ($p2.Y - $p1.Y) * $i / 8.0))
  [HexuWin32]::MouseMoveAbs($ix, $iy)
  Start-Sleep -Milliseconds 20
}
[HexuWin32]::MouseFlag(0x0004, 0)
`);
    await Bun.sleep(80);
  }

  async scrollWindowPoint(
    pid: number,
    localX: number,
    localY: number,
    scale: number,
    deltaSteps: number,
  ): Promise<void> {
    const px = Math.round(localX * scale);
    const py = Math.round(localY * scale);
    const wheelDelta = Math.round(-deltaSteps * 120) >>> 0;
    this.runWin32(`
$p = Get-Process -Id ${pid}
$pt = New-Object HexuWin32+POINT; $pt.X = ${px}; $pt.Y = ${py}
[HexuWin32]::ClientToScreen($p.MainWindowHandle, [ref]$pt) | Out-Null
[HexuWin32]::MouseMoveAbs($pt.X, $pt.Y)
Start-Sleep -Milliseconds 30
[HexuWin32]::MouseFlag(0x0800, ${wheelDelta})
`);
    await Bun.sleep(80);
  }

  async typeText(text: string): Promise<void> {
    const b64 = Buffer.from(text, "utf8").toString("base64");
    this.runWin32(`
$txt = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('${b64}'))
[HexuWin32]::TypeUnicode($txt)
`);
    await Bun.sleep(80);
  }

  async keyChord(chord: string): Promise<void> {
    const vks = chord.split("+").map(mapVk);
    const downs = vks.map((vk) => `[HexuWin32]::KeyVk(${vk}, $false); Start-Sleep -Milliseconds 15`).join("\n");
    const ups = [...vks].reverse().map((vk) => `[HexuWin32]::KeyVk(${vk}, $true); Start-Sleep -Milliseconds 15`).join("\n");
    this.runWin32(`${downs}\nStart-Sleep -Milliseconds 25\n${ups}`);
    await Bun.sleep(100);
  }

  async setClipboardText(text: string): Promise<void> {
    const b64 = Buffer.from(text, "utf8").toString("base64");
    ps(`
Add-Type -AssemblyName System.Windows.Forms
$txt = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('${b64}'))
[System.Windows.Forms.Clipboard]::SetText($txt)
`);
    await Bun.sleep(80);
  }

  async getClipboardText(): Promise<string> {
    const r = ps(`
Add-Type -AssemblyName System.Windows.Forms
[Console]::Out.Write([System.Windows.Forms.Clipboard]::GetText())
`);
    return r.stdout;
  }

  async setClipboardImagePng(pngPath: string): Promise<void> {
    const escaped = pngPath.replace(/'/g, "''");
    ps(`
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$img = [System.Drawing.Image]::FromFile('${escaped}')
[System.Windows.Forms.Clipboard]::SetImage($img)
$img.Dispose()
`);
    await Bun.sleep(100);
  }

  async resizeWindow(pid: number, width: number, height: number): Promise<void> {
    this.runWin32(`
$p = Get-Process -Id ${pid}
[HexuWin32]::ShowWindow($p.MainWindowHandle, 9) | Out-Null
[HexuWin32]::SetWindowPos($p.MainWindowHandle, [IntPtr]::Zero, 40, 40, ${width}, ${height}, 0x0040) | Out-Null
`);
    await Bun.sleep(150);
  }

  async maximizeWindow(pid: number): Promise<void> {
    this.runWin32(`
$p = Get-Process -Id ${pid}
[HexuWin32]::ShowWindow($p.MainWindowHandle, 3) | Out-Null
`);
    await Bun.sleep(150);
  }

  async restoreWindow(pid: number): Promise<void> {
    this.runWin32(`
$p = Get-Process -Id ${pid}
[HexuWin32]::ShowWindow($p.MainWindowHandle, 9) | Out-Null
`);
    await Bun.sleep(150);
  }

  async captureOsScreenshot(outPngPath: string): Promise<{ exists: boolean; bytes: number }> {
    const escaped = outPngPath.replace(/'/g, "''");
    ps(`
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap($bounds.Width, $bounds.Height)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$bmp.Save('${escaped}', [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
`);
    const ok = existsSync(outPngPath);
    return { exists: ok, bytes: ok ? statSync(outPngPath).size : 0 };
  }

  async countRunningHexuUi(): Promise<number> {
    const r = ps(`@(Get-Process -Name hexu-ui -ErrorAction SilentlyContinue).Count`);
    return Number(r.stdout || "0");
  }

  async checkCrashDumps(sinceMs: number): Promise<string[]> {
    const iso = new Date(sinceMs).toISOString();
    const r = ps(`
$cutoff = [DateTime]::Parse('${iso}')
$paths = @("$env:LOCALAPPDATA\\CrashDumps", "$env:TEMP")
$found = @()
foreach ($p in $paths) {
  if (Test-Path $p) {
    $found += Get-ChildItem -Path $p -Filter "*hexu-ui*.dmp" -ErrorAction SilentlyContinue | Where-Object { $_.LastWriteTimeUtc -ge $cutoff } | ForEach-Object { $_.FullName }
  }
}
$found -join "\`n"
`);
    return r.stdout ? r.stdout.split("\n").filter(Boolean) : [];
  }
}
