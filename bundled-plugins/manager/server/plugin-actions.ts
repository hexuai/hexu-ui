import type { PaseoApi } from "./context";
import type { z } from "zod";
import type { pluginActions, SurfaceResult } from "../shared/surface";
import { preview } from "./targets";
import type { UiBridge } from "./actions";
import { isSensitiveKey, redactUntrustedText, sanitizeUntrustedValue } from "./plugin-summaries";

const MAX_BYTES = 32 * 1024;
const OUTPUT_LIMITS = { maxDepth: 8, maxStringLen: 4000, maxArrayLen: 100, maxObjectKeys: 100 };

/** Preserve input field names while dropping examples and defaults that may contain credentials. */
function cleanDescription(value: unknown, depth = 0, properties = false): unknown {
  if (typeof value === "string") return redactUntrustedText(value, 1000);
  if (typeof value !== "object" || value === null) return value;
  if (depth >= 16) return "[truncated]";
  if (Array.isArray(value)) return value.map((item) => cleanDescription(item, depth + 1));
  return Object.fromEntries(
    Object.entries(value)
      .filter(([key]) => !["__proto__", "constructor", "prototype"].includes(key)
        && (properties || (!isSensitiveKey(key) && !["default", "examples", "example", "const"].includes(key))))
      .map(([key, item]) => [redactUntrustedText(key, 300), cleanDescription(item, depth + 1, key === "properties")]),
  );
}

/** Forwards to hexu-ui, which asks the plugin itself what an action does and whether it changes something. */
export async function runPluginActions(
  _paseo: PaseoApi,
  bridge: UiBridge,
  input: z.infer<typeof pluginActions.input>,
): Promise<SurfaceResult> {
  if (!["list", "compile_all", "check_updates", "updates", "update_all"].includes(input.action) && !input.pluginId)
    return { ok: false, message: "Specify pluginId." };
  if (["run", "describe"].includes(input.action) && !input.actionId)
    return { ok: false, message: "Specify pluginId and actionId from list." };
  if (input.action !== "run" && input.input !== undefined)
    return { ok: false, message: "Supply input only with run." };
  if (!["list", "describe", "run"].includes(input.action)) {
    const check = preview(input, !["health", "updates"].includes(input.action), input.action + (input.pluginId ? " plugin " + redactUntrustedText(input.pluginId) : " plugins"));
    if (check) return check;
  }
  const result = await bridge.request("plugins", input);
  if (input.action === "list") return boundedPage(result, "actions", input.offset);
  return boundedResult(result, input.action === "describe", input);
}

export function boundedPage(result: SurfaceResult, key: "posts" | "actions", offset = 0): SurfaceResult {
  const all = result.data?.[key];
  if (!Array.isArray(all)) return boundedResult(result);
  const page = all.slice(offset, offset + OUTPUT_LIMITS.maxArrayLen);
  for (;;) {
    const next = offset + page.length;
    const data = { ...result.data, [key]: page, total: all.length, nextOffset: next < all.length ? next : null };
    const reply = boundedResult({ ...result, data });
    if (reply.data || page.length <= 1) return reply;
    page.length = Math.ceil(page.length / 2);
  }
}

export function boundedResult(
  result: SurfaceResult,
  schema = false,
  input: Partial<z.infer<typeof pluginActions.input>> = {},
): SurfaceResult {
  const message = redactUntrustedText(result.message, 1000);
  if (!result.data) return { ...result, message };
  // hexu-ui sets dryRun on what it only checked.
  const ran = input.action === "run" && result.dryRun === undefined;
  const data = (schema ? cleanDescription(result.data) : sanitizeUntrustedValue(result.data, OUTPUT_LIMITS)) as Record<string, unknown>;
  const reply = { ...result, message, data: { ...data, untrusted: true } };
  const bytes = new TextEncoder().encode(JSON.stringify(reply)).length;
  if (bytes <= MAX_BYTES) return reply;
  const pluginId = redactUntrustedText(input.pluginId ?? "");
  const actionId = redactUntrustedText(input.actionId ?? "");
  if (ran && result.ok)
    return { ...result, message: "The action ran. Its output is too large to show.", data: { pluginId, actionId, bytes, truncated: true, untrusted: true } };
  return { ok: false, message: "The answer is too large. Narrow it with pluginId or query." };
}
