import type { UiActionKind } from "../shared/contracts";
import type { UiBridge } from "./actions";
import type { MemoryBackend } from "./memory";
import type { ManagerStore } from "./store";
import { buildManagerStatus } from "./actions";

type Guard = { confirm?: boolean; dryRun?: boolean };

export async function forgetMemory(
  store: ManagerStore,
  bridge: UiBridge,
  input: Guard & { key: string },
  memory: MemoryBackend = store.memory,
) {
  if (input.dryRun || input.confirm !== true)
    return {
      key: input.key,
      removed: false,
      totalCount: await memory.count(),
      dryRun: !!input.dryRun,
      requiresConfirmation: input.confirm !== true,
    };
  const result = await memory.forget(input.key);
  if (result.removed) await bridge.notifyStatus(await buildManagerStatus(store, bridge, memory));
  return result;
}

export async function dispatchUi(
  bridge: UiBridge,
  input: Guard & { kind: UiActionKind; payload?: Record<string, unknown> },
) {
  const { kind } = input;
  if (kind === "surface") throw new Error("Use a typed Manager action.");
  const payload = { ...input.payload };
  const action = String(payload.action ?? "")
    .trim()
    .toLowerCase();
  const guarded =
    [
      "archive_workspace",
      "detach_subagents",
      "archive_agents",
      "cancel_agents",
      "close_tab",
      "port_forward",
    ].includes(kind) ||
    kind === "set_plugin_enabled" ||
    (kind === "cua_action" && action !== "open") ||
    (kind === "schedule_action" && ["run", "run_once", "delete"].includes(action)) ||
    (kind === "inbox_action" &&
      ["archive_finished", "respond_permission", "answer_question"].includes(action)) ||
    (kind === "hive_action" &&
      [
        "start_run",
        "launch_run",
        "stop_run",
        "cancel_run",
        "stop_task",
        "delete_run",
        "delete_task",
        "clear_completed",
        "retry_run",
        "retry_task",
        "approve_run",
        "approve_task",
        "reject_run",
        "reject_task",
      ].includes(action));
  const requiresConfirmation = guarded && (input.confirm ?? payload.confirm) !== true;
  if (input.dryRun === true || payload.dryRun === true || requiresConfirmation) {
    return {
      queued: false,
      deliveredToSubscribers: 0,
      requiresConfirmation,
      dryRun: input.dryRun === true || payload.dryRun === true,
      action: { id: "", createdAt: new Date().toISOString(), kind, payload },
    };
  }
  if (guarded) payload.confirm = true;
  return bridge.enqueueAction(kind, payload);
}
