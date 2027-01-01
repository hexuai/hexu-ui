import type { PaseoApi } from "./context";
import type { SurfaceResult } from "../shared/surface";
import {
  listAllAgents,
  listAllWorkspaces,
  resolveAgentQuery,
  resolveWorkspaceFromList,
} from "./agent-ops";

export function preview(
  input: { dryRun?: boolean; confirm?: boolean },
  guarded: boolean,
  description: string,
): SurfaceResult | null {
  const requiresConfirmation = guarded && input.confirm !== true;
  if (input.dryRun === true)
    return { ok: true, dryRun: true, requiresConfirmation, message: "Would " + description };
  if (requiresConfirmation)
    return { ok: false, requiresConfirmation, message: "Requires confirm: true to " + description };
  return null;
}

export async function workspaceTarget(
  paseo: PaseoApi,
  input: { workspaceId?: string; workspace?: string },
) {
  if (!input.workspaceId && !input.workspace) return null;
  const match = resolveWorkspaceFromList(await listAllWorkspaces(paseo), input);
  if (match.status === "resolved") return match.workspace;
  if (match.status === "ambiguous")
    throw new Error(
      "Ambiguous workspace. Specify workspaceId: " + match.candidates.map((c) => c.id).join(", "),
    );
  throw new Error("Workspace not found.");
}

export async function agentTarget(
  paseo: PaseoApi,
  input: { agentId?: string; agent?: string },
  workspaceId?: string,
) {
  const pool = (await listAllAgents(paseo)).filter(
    (a) => !a.archivedAt && (!workspaceId || a.workspaceId === workspaceId),
  );
  if (input.agentId) {
    const found = pool.find((a) => a.id === input.agentId);
    if (found) return found;
  } else if (input.agent) {
    const match = resolveAgentQuery(pool, input.agent);
    if (match.status === "resolved") return match.agent;
    if (match.status === "ambiguous")
      throw new Error(
        "Ambiguous agent. Specify agentId: " + match.agents.map((a) => a.id).join(", "),
      );
  }
  throw new Error("Specify an existing agentId or agent.");
}
