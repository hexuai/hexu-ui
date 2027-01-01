import type { z } from "zod";
import type { builtinAction, SurfaceResult } from "../shared/surface";
import type { UiBridge } from "./actions";
import type { PaseoApi } from "./context";
import { boundedResult } from "./plugin-actions";
import { preview } from "./targets";

const reads = new Set(["schedule_logs", "background_work", "questions", "live_sessions", "subagents", "runtime", "profiles", "aliases", "focus_sets", "speech_models", "cleanup_targets", "cleanup_scan"]);

export async function builtin(
  _paseo: PaseoApi,
  bridge: UiBridge,
  input: z.infer<typeof builtinAction.input>,
): Promise<SurfaceResult> {
  const check = preview(input, !reads.has(input.action), input.action);
  if (check) return check;
  return boundedResult(await bridge.request("builtin", input));
}
