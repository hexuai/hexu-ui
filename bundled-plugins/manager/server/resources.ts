import type { PaseoApi } from "./context";
import type { z } from "zod";
import type { resourceAction, SurfaceResult } from "../shared/surface";
import type { UiBridge } from "./actions";
import { preview } from "./targets";

export async function resources(
  _paseo: PaseoApi,
  bridge: UiBridge,
  input: z.output<typeof resourceAction.input>,
): Promise<SurfaceResult> {
  const { action } = input;
  const required: Partial<Record<typeof action, (keyof typeof input)[]>> = {
    set_auto_optimize: ["enabled"],
    qos_restore: ["agentId"],
    set_agent_priority: ["agentId", "priority"],
    set_cpu_limit: ["percent"],
    set_disk_limit: ["diskMode"],
    compact_database: ["mode"],
    clean_scratch: ["path", "born"],
    stop_process: ["pid", "started"],
  };
  for (const key of required[action] ?? []) {
    if (input[key] === undefined) return { ok: false, message: action + " requires " + key };
  }
  const guarded = !["summary", "inspect", "refresh", "history", "qos_log"].includes(action);
  const target = input.path ?? input.pid ?? input.agentId ?? input.mode ?? "";
  const check = preview(input, guarded, (action.replaceAll("_", " ") + " " + target).trim());
  if (check) return { ...check, data: { ...input } };
  return bridge.request("resources", input);
}
