// Cross-platform OS input, windowing, clipboard, and verification driver contract.

export type PlatformKind = "linux-x11" | "linux-wayland" | "windows";

export interface OsDriver {
  readonly kind: PlatformKind;
  focusApp(pid: number): Promise<void>;
  /** Click at window-local logical coordinates (points); driver converts to OS screen coords. */
  clickWindowPoint(
    pid: number,
    localX: number,
    localY: number,
    scale: number,
    button?: "left" | "right",
  ): Promise<void>;
  dragWindowPoints(
    pid: number,
    fromX: number,
    fromY: number,
    toX: number,
    toY: number,
    scale: number,
  ): Promise<void>;
  scrollWindowPoint(pid: number, localX: number, localY: number, scale: number, deltaSteps: number): Promise<void>;
  typeText(text: string): Promise<void>;
  /** Chord examples: "ctrl+k", "ctrl+shift+k", "shift+Return", "Escape", "Up", "Down", "Return", "ctrl+b", "ctrl+e", "ctrl+backslash", "ctrl+c", "ctrl+v", "ctrl+z", "ctrl+y". */
  keyChord(chord: string): Promise<void>;
  setClipboardText(text: string): Promise<void>;
  getClipboardText(): Promise<string>;
  setClipboardImagePng(pngPath: string): Promise<void>;
  resizeWindow(pid: number, width: number, height: number): Promise<void>;
  maximizeWindow(pid: number): Promise<void>;
  restoreWindow(pid: number): Promise<void>;
  captureOsScreenshot(outPngPath: string): Promise<{ exists: boolean; bytes: number }>;
  countRunningHexuUi(): Promise<number>;
  checkCrashDumps(sinceMs: number): Promise<string[]>;
}
