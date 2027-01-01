import { defineRpc } from "@getpaseo/plugin";
import { z } from "zod";

export const MANAGER_SUMMARY_RPC_NAME = "manager.summary";
export const MANAGER_SUMMARY_VERSION = 1;
export const PLUGIN_SUMMARY_MAX_BYTES = 8192;
export const PLUGIN_SUMMARY_DEFAULT_TIMEOUT_MS = 2500;
export const PLUGIN_SUMMARY_MIN_TIMEOUT_MS = 200;
export const PLUGIN_SUMMARY_MAX_TIMEOUT_MS = 3000;
export const PLUGIN_SUMMARY_MAX_DESCRIPTION_LEN = 240;
export const PLUGIN_SUMMARY_MAX_STRING_LEN = 200;
export const PLUGIN_SUMMARY_MAX_ARRAY_LEN = 25;
export const PLUGIN_SUMMARY_MAX_OBJECT_KEYS = 40;
export const PLUGIN_SUMMARY_MAX_DEPTH = 5;

export const pluginSummaryStatusSchema = z.enum(["ok", "unavailable"]);
export type PluginSummaryStatus = z.infer<typeof pluginSummaryStatusSchema>;

export const pluginSummarySourceSchema = z.enum([
  "plugin_rpc",
  "adapter_rpc",
  "read_only_state",
  "unavailable",
]);
export type PluginSummarySource = z.infer<typeof pluginSummarySourceSchema>;

export const pluginSummaryManifestSchema = z.object({
  id: z.string().trim().min(1).max(120),
  description: z.string().trim().min(1).max(PLUGIN_SUMMARY_MAX_DESCRIPTION_LEN),
});
export type PluginSummaryManifest = z.infer<typeof pluginSummaryManifestSchema>;

export const pluginSummaryDeclarationSchema = z.object({
  id: z.string(),
  name: z.string(),
  description: z.string(),
  enabled: z.boolean().nullable(),
  installed: z.boolean(),
  source: z.enum(["builtin", "manifest", "configured"]),
  hasAdapter: z.boolean(),
  rpcMethod: z.string(),
});
export type PluginSummaryDeclaration = z.infer<typeof pluginSummaryDeclarationSchema>;

/**
 * Standard read-only payload returned by any plugin implementing `manager.summary`.
 * Manager validates, sanitizes, marks as untrusted, and enforces size/timeout limits on this payload.
 */
export const pluginSummaryResponseSchema = z.object({
  version: z.literal(MANAGER_SUMMARY_VERSION).optional(),
  id: z.string().trim().min(1).max(120),
  description: z.string().trim().min(1).max(500),
  status: pluginSummaryStatusSchema,
  dataAt: z.string().nullable(),
  summary: z.record(z.string(), z.unknown()).optional(),
  warnings: z.array(z.string()).optional(),
  reason: z.string().optional(),
});
export type PluginSummaryResponse = z.infer<typeof pluginSummaryResponseSchema>;

/** Normalized, sanitized, bounded summary returned by Manager. */
export const pluginSummaryResultSchema = z.object({
  id: z.string(),
  description: z.string(),
  status: pluginSummaryStatusSchema,
  dataAt: z.string().nullable(),
  untrusted: z.literal(true),
  source: pluginSummarySourceSchema,
  summary: z.record(z.string(), z.unknown()).optional(),
  warnings: z.array(z.string()).optional(),
  truncated: z.boolean().optional(),
  byteLength: z.number().int().nonnegative(),
  reason: z.string().optional(),
});
export type PluginSummaryResult = z.infer<typeof pluginSummaryResultSchema>;

export const pluginSummariesInputSchema = z.object({
  action: z.enum(["list", "read"]),
  pluginId: z.string().trim().min(1).max(120).optional(),
  timeoutMs: z
    .number()
    .int()
    .min(PLUGIN_SUMMARY_MIN_TIMEOUT_MS)
    .max(PLUGIN_SUMMARY_MAX_TIMEOUT_MS)
    .optional(),
});
export type PluginSummariesInput = z.infer<typeof pluginSummariesInputSchema>;

export const pluginSummariesOutputSchema = z.object({
  ok: z.boolean(),
  action: z.enum(["list", "read"]),
  untrusted: z.literal(true),
  collectedAt: z.string(),
  count: z.number().int().nonnegative(),
  declarations: z.array(pluginSummaryDeclarationSchema).optional(),
  availableCount: z.number().int().nonnegative().optional(),
  unavailableCount: z.number().int().nonnegative().optional(),
  summaries: z.array(pluginSummaryResultSchema).optional(),
  message: z.string().optional(),
});
export type PluginSummariesOutput = z.infer<typeof pluginSummariesOutputSchema>;

export const pluginSummaries = defineRpc({
  name: "manager.plugins.summaries",
  input: pluginSummariesInputSchema,
  output: pluginSummariesOutputSchema,
});
