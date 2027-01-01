import type { PaseoApi } from "./context";
import type { z } from "zod";
import type { browserAction, layoutAction, viewsAction, SurfaceResult } from "../shared/surface";
import type { UiBridge } from "./actions";
import { boundedPage } from "./plugin-actions";
import { preview, workspaceTarget } from "./targets";

type Layout = z.infer<typeof layoutAction.input>;
type Browser = z.infer<typeof browserAction.input>;
type View = z.infer<typeof viewsAction.input>;

async function dispatch(
  paseo: PaseoApi,
  bridge: UiBridge,
  domain: string,
  input: Layout | Browser | View,
  guarded: boolean,
): Promise<SurfaceResult> {
  const ws = await workspaceTarget(paseo, input);
  const check = preview(input, guarded, input.action + (ws ? " in " + ws.displayLabel : ""));
  return check ?? bridge.request(domain, { ...input, workspaceId: ws?.id });
}

export function layout(paseo: PaseoApi, bridge: UiBridge, input: Layout) {
  const { action, agentId, agentIds, name, groupId } = input;
  if (action === "order_pinned_workspaces") {
    const { workspaceId, workspace, ...args } = input;
    return bridge.request("layout", args);
  }
  if (["order_tabs", "order_groups", "set_group_color", "set_group_collapsed", "resize_split"].includes(action)) {
    // hexu-ui plans these previews from the same live state used for execution.
    return workspaceTarget(paseo, input).then((ws) =>
      bridge.request("layout", { ...input, workspaceId: ws?.id }),
    );
  }
  if (["switch_tab", "rename_tab", "close_tab", "pin_tab"].includes(action) && !agentId)
    throw new Error("Specify agentId.");
  if (action === "set_window_state" && !input.windowState) throw new Error("Specify windowState.");
  if (action === "zoom" && !input.zoomAction) throw new Error("Specify zoomAction.");
  if (action === "broadcast" && !input.broadcastMode) throw new Error("Specify broadcastMode.");
  if (action === "broadcast" && input.broadcastMode === "tabs" && !agentIds?.length)
    throw new Error("Specify agentIds for broadcastMode tabs.");
  if (["rename_tab", "rename_group"].includes(action) && !name) throw new Error("Specify name.");
  if (action === "rename_group" && !groupId) throw new Error("Specify groupId.");
  if (
    (action === "group" && !agentIds && !agentId) ||
    (action === "ungroup" && !groupId && !agentId)
  )
    throw new Error("Specify the tabs or group.");
  return dispatch(
    paseo,
    bridge,
    "layout",
    input,
    ["close_tab", "close_other_tabs", "close_tabs_left", "close_tabs_right"].includes(action),
  );
}

export function browser(paseo: PaseoApi, bridge: UiBridge, input: Browser) {
  if (input.action === "open" || input.action === "navigate") {
    if (
      !input.url ||
      !/^https?:\/\/[^\s/]+/i.test(input.url) ||
      /[\x00-\x20\x7f\\]/.test(input.url)
    )
      throw new Error("Specify an HTTP or HTTPS URL.");
    const url = new URL(input.url);
    if (url.username || url.password) throw new Error("Credentials in URLs are not supported.");
  }
  if (!["open", "list"].includes(input.action) && !input.browserId)
    throw new Error("Specify browserId.");
  return dispatch(paseo, bridge, "browser", input, input.action === "close");
}

export function views(paseo: PaseoApi, bridge: UiBridge, input: View) {
  const { action, path } = input;
  if (
    [
      "keep",
      "snooze",
      "open_workspace",
      "archive",
      "board_post",
      "board_reply",
      "board_pin",
      "board_unpin",
      "board_delete",
      "board_read",
      "arena_launch",
    ].includes(action) &&
    !input.workspaceId &&
    !input.workspace
  )
    throw new Error("Specify workspace or workspaceId.");
  if (action === "arena_launch" && !input.prompt) throw new Error("Specify prompt.");
  if (action === "board_reply" && !input.parentId) throw new Error("Specify parentId.");
  if (["board_pin", "board_unpin", "board_delete"].includes(action) && !input.postId)
    throw new Error("Specify postId.");
  if ((action === "board_post" || action === "board_reply") && !input.text) throw new Error("Specify text.");
  if (action === "review_send") {
    if (!input.agentId || !input.text || new TextEncoder().encode(input.text).length > 2048)
      throw new Error("Specify agentId and the exact review draft (up to 2048 bytes).");
    const check = preview(input, true, "send the review draft to " + input.agentId);
    if (check) return { ...check, data: { agentId: input.agentId, text: input.text } };
  }
  if (action === "review_stage" && (!input.agentId || !input.path || !input.line || !input.side || !input.text))
    throw new Error("Specify agentId, path, line, side and comment text.");
  if (action === "open_view" && !input.view) throw new Error("Specify view.");
  if (action === "step_workspace" && !input.direction) throw new Error("Specify direction (back or forward).");
  if (action === "yolo_set" && input.enabled === undefined) throw new Error("Specify enabled.");
  if (action === "explorer" && !input.tab) throw new Error("Specify tab.");
  if (
    action === "open_file" &&
    (!path ||
      path.includes("\0") ||
      path.includes(":") ||
      path.split(/[\\/]/).some((p) => !p || p === ".." || p === "."))
  )
    throw new Error("Specify a workspace-relative file path.");
  if (action.startsWith("board_")) return dispatch(paseo, bridge, "views", input, action !== "board_read").then((result) => boundedPage(result, "posts", input.offset));
  return dispatch(
    paseo,
    bridge,
    "views",
    input,
    ["archive", "arena_launch", "arena_stop", "memory_compress", "dictation_start", "sortie_stats", "sortie_open", "bug_triage_start"].includes(action) ||
      (action === "yolo_set" && input.enabled === true),
  );
}
