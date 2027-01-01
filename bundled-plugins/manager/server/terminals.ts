import type { PaseoApi } from "./context";
import type { z } from "zod";
import type { SurfaceResult, terminalAction } from "../shared/surface";
import type { UiBridge } from "./actions";
import { preview, workspaceTarget } from "./targets";

export async function terminals(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: z.infer<typeof terminalAction.input>,
): Promise<SurfaceResult> {
  const { action, terminalId, remotePort, localPort, forwardId } = input;
  if (["list_ports", "open_port", "forward", "reverse", "stop_forward"].includes(action)) {
    if (["forward", "reverse"].includes(action) && !remotePort)
      throw new Error("Specify remotePort.");
    if (action === "reverse" && !localPort) throw new Error("Specify localPort.");
    if (["open_port", "stop_forward"].includes(action) && forwardId === undefined)
      throw new Error("Specify forwardId.");
    return (
      preview(
        input,
        ["forward", "reverse", "stop_forward"].includes(action),
        action + " " + (forwardId ?? remotePort ?? ""),
      ) ?? bridge.request("ports", input)
    );
  }
  const ws = await workspaceTarget(paseo, input);
  if (action === "quick" || (action === "open" && !terminalId)) {
    return (
      preview(input, false, action) ??
      bridge.request("terminal", { action, workspaceId: ws?.id, open: input.open })
    );
  }
  if (action === "create") {
    if (!ws) throw new Error("Specify a workspace.");
    if (input.command) throw new Error("Use run with a terminalId to execute a command.");
    const check = preview(input, false, "create a terminal in " + ws.displayLabel);
    if (check) return check;
    const handle = await paseo.terminals.create({ workspaceId: ws.id, name: input.name });
    return {
      ok: true,
      message: "Terminal created.",
      data: { terminalId: handle.id, workspaceId: ws.id },
    };
  }
  const { entries } = await paseo.terminals.list({ workspaceId: ws?.id });
  if (action === "list")
    return {
      ok: true,
      message: "Workspace terminals",
      data: {
        terminals: entries.map(({ id, workspaceId, name, title, cwd }) => ({
          id,
          workspaceId,
          name,
          title,
          cwd,
        })),
      },
    };
  const terminal = entries.find((t) => t.id === terminalId && (!ws || t.workspaceId === ws.id));
  if (!terminal) throw new Error("Specify an existing terminalId in the target workspace.");
  if (terminal.name === "Install smolvm" && ["capture", "send", "run", "close"].includes(action))
    return { ok: false, message: "Use the visible hexu terminal to interact with the smolvm installer." };
  if ((action === "run" && !input.command) || (action === "send" && !input.input))
    throw new Error("run requires command and send requires input.");
  const check = preview(
    input,
    ["close", "send", "run"].includes(action),
    action + " terminal " + terminal.id,
  );
  if (check) return check;
  const handle = paseo.terminals.ref(terminal);
  if (action === "capture") {
    const count = input.lines ?? 80;
    const { lines, totalLines } = await handle.capture({ start: -count, stripAnsi: true });
    return {
      ok: true,
      message: "Recent terminal output",
      data: {
        terminalId,
        totalLines,
        lines: lines.slice(-count).map((line) => line.slice(0, 2048)),
      },
    };
  }
  if (action === "close") {
    await handle.kill();
    return { ok: true, message: "Terminal closed." };
  }
  if (action === "send" || action === "run") {
    const written = handle.write(action === "send" ? input.input! : input.command + "\r");
    return {
      ok: true,
      message: "Input sent. Capture output to check execution.",
      data: { terminalId, written },
    };
  }
  return bridge.request("terminal", {
    action: "focus",
    workspaceId: terminal.workspaceId,
    terminalId,
  });
}
