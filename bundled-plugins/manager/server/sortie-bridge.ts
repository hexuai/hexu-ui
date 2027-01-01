import { execCommand } from "@getpaseo/plugin/server";
import type { SortieActionKind, SortieSession } from "../shared/contracts";

const SESSION_ID_RE = /^(?:[0-9]{4})?[0-9]{4}-[0-9]{6}$/;
const PROFILE_RE = /^[a-z][a-z0-9-]{0,40}$/;
const VALID_BACKENDS = new Set(["grok", "runpod", "ssh", "provider"]);
const DESTRUCTIVE_ACTIONS = new Set<SortieActionKind>(["stop", "release"]);
const MAX_BUFFER = 2 * 1024 * 1024;

export interface CommandRunnerResult {
  stdout: string;
  stderr: string;
}

export type CommandRunner = (
  command: string,
  args: string[],
  options: { timeout: number; maxBuffer: number; cwd?: string; signal?: AbortSignal },
) => Promise<CommandRunnerResult>;

export function defaultCommandRunner(
  command: string,
  args: string[],
  options: { timeout: number; maxBuffer: number; cwd?: string; signal?: AbortSignal },
): Promise<CommandRunnerResult> {
  return execCommand(command, args, options);
}

function stripAnsi(value: string): string {
  return value
    .replace(/(?:\x1b[\]PX^_]|[\x90\x98\x9d-\x9f])[^\x07\x1b\x9c\n]*(?:\x07|\x1b\\|\x9c)?/g, "")
    .replace(/(?:\x1b\[|\x9b)[0-?]*[ -/]*[@-~]/g, "")
    .replace(/\x1b[ -/]*[0-~]/g, "")
    .replace(/\r\n?/g, "\n");
}

function cleanField(value: unknown, maxLen = 200): string {
  if (typeof value !== "string") return "";
  return stripAnsi(value).replace(/\s+/g, " ").trim().slice(0, maxLen);
}

function githubRepository(remote: string): string {
  const match =
    /^(?:https?:\/\/(?:[^/@\s]+@)?github\.com\/|(?:ssh:\/\/)?git@github\.com[:/])([a-z0-9_.-]+\/[a-z0-9_.-]+)\/?$/i.exec(
      remote.trim(),
    );
  return match?.[1].replace(/\.git$/i, "").toLowerCase() ?? "";
}

export interface SortieSessionsResult {
  available: boolean;
  sessions: SortieSession[];
  warning: string;
  error: string | null;
  updatedAt: string;
}

export async function listSortieSessions(options: {
  runner?: CommandRunner;
  timeoutMs?: number;
  signal?: AbortSignal;
  workspace?: {
    workspaceDirectory: string;
    projectKind: string | null;
    branch?: string | null;
  } | null;
} = {}): Promise<SortieSessionsResult> {
  const runner = options.runner ?? defaultCommandRunner;
  const timeout = options.timeoutMs ?? 12_000;
  const updatedAt = new Date().toISOString();

  let stdout = "";
  let stderr = "";
  try {
    const res = await runner("sortie", ["-o", "json", "ls"], {
      timeout,
      maxBuffer: MAX_BUFFER,
      signal: options.signal,
    });
    stdout = res.stdout;
    stderr = res.stderr;
  } catch (error) {
    const err = error as { code?: string | number; killed?: boolean; stderr?: string; message?: string };
    if (err.code === "ENOENT") {
      return {
        available: false,
        sessions: [],
        warning: "",
        error: "Sortie CLI is not installed on the daemon host PATH.",
        updatedAt,
      };
    }
    if (err.killed) {
      return {
        available: true,
        sessions: [],
        warning: "",
        error: `Sortie ls timed out after ${Math.ceil(timeout / 1000)}s.`,
        updatedAt,
      };
    }
    const detail = cleanField(err.stderr || err.message || "Sortie ls failed.", 400);
    return {
      available: true,
      sessions: [],
      warning: "",
      error: detail,
      updatedAt,
    };
  }

  let items: unknown;
  try {
    items = JSON.parse(stdout)?.items;
  } catch {
    return {
      available: true,
      sessions: [],
      warning: "",
      error: "Sortie returned unreadable JSON output.",
      updatedAt,
    };
  }

  if (!Array.isArray(items)) {
    return {
      available: true,
      sessions: [],
      warning: "",
      error: "Sortie returned an unexpected session list format.",
      updatedAt,
    };
  }

  const machineErrors = new Map<string, string>();
  const warnings: string[] = [];
  for (const rawLine of stderr.split("\n")) {
    const line = cleanField(rawLine, 300).replace(/^warning:\s*/i, "");
    if (!line) continue;
    const probe = /^([0-9-]+): machine status unknown: (.*)$/.exec(line);
    if (probe) machineErrors.set(probe[1], probe[2]);
    else warnings.push(line);
  }

  const sessions: SortieSession[] = [];
  const seen = new Set<string>();
  for (const item of items) {
    const rec = item as Record<string, unknown> | null;
    const id = rec?.id;
    if (typeof id !== "string" || !SESSION_ID_RE.test(id) || seen.has(id)) continue;
    seen.add(id);
    sessions.push({
      id,
      name: cleanField(rec?.name),
      machine: cleanField(rec?.machine, 40) || "unknown",
      machineError: machineErrors.get(id) ?? "",
      backend: cleanField(rec?.backend, 40),
      profile: cleanField(rec?.profile, 60),
      repo: cleanField(rec?.repo, 200),
      branch: cleanField(rec?.branch, 120),
      created: cleanField(rec?.created, 60),
    });
  }

  let scoped = sessions;
  if (options.workspace) {
    let repo = "";
    if (options.workspace.projectKind === "git" && options.workspace.branch) {
      try {
        const remote = await runner("git", ["remote", "get-url", "origin"], {
          cwd: options.workspace.workspaceDirectory,
          timeout: 2_000,
          maxBuffer: 4096,
          signal: options.signal,
        });
        repo = githubRepository(remote.stdout);
      } catch {
        // Repo may not have a GitHub origin.
      }
    }
    if (repo && options.workspace.branch) {
      scoped = sessions.filter(
        (s) => s.repo.toLowerCase() === repo && s.branch === options.workspace?.branch,
      );
    } else {
      scoped = [];
      warnings.push("Workspace needs a GitHub origin and checked-out branch to match Sortie sessions.");
    }
  }

  return {
    available: true,
    sessions: scoped,
    warning: warnings.slice(0, 5).join("\n"),
    error: null,
    updatedAt,
  };
}

export async function listSortieProfiles(options: {
  runner?: CommandRunner;
  timeoutMs?: number;
  signal?: AbortSignal;
} = {}): Promise<{ available: boolean; profiles: string[]; error: string | null }> {
  const runner = options.runner ?? defaultCommandRunner;
  const timeout = options.timeoutMs ?? 10_000;

  try {
    const { stdout } = await runner("sortie", ["-o", "json", "profiles"], {
      timeout,
      maxBuffer: MAX_BUFFER,
      signal: options.signal,
    });
    const items: unknown = JSON.parse(stdout)?.items;
    if (!Array.isArray(items)) {
      return { available: true, profiles: [], error: "Unsupported Sortie profiles format." };
    }
    const profiles = items
      .map((item) => (item as Record<string, unknown> | null)?.name)
      .filter((name): name is string => typeof name === "string" && PROFILE_RE.test(name));
    return { available: true, profiles, error: null };
  } catch (error) {
    const err = error as { code?: string | number; message?: string; stderr?: string };
    if (err.code === "ENOENT") {
      return {
        available: false,
        profiles: [],
        error: "Sortie CLI is not installed on the daemon host PATH.",
      };
    }
    return {
      available: true,
      profiles: [],
      error: cleanField(err.stderr || err.message || "Could not load Sortie profiles.", 300),
    };
  }
}

const SESSION_COMMANDS: Record<
  Exclude<SortieActionKind, "launch">,
  { title: string; args: readonly string[] }
> = {
  attach: { title: "Attach", args: ["attach"] },
  follow: { title: "Follow logs", args: ["logs", "--follow=true", "--tail=100"] },
  stop: { title: "Stop workload", args: ["stop"] },
  resume: { title: "Resume machine", args: ["resume"] },
  release: { title: "Release machine", args: ["rm"] },
};

export async function runSortieAction(
  input: {
    action: SortieActionKind;
    workspaceId: string;
    sessionId: string;
    profile: string;
    backend: string;
    dryRun?: boolean;
    confirm: boolean;
    confirmation: string;
  },
  deps: {
    createTerminal: (options: { name: string; command: string; args: string[] }) => Promise<unknown>;
    knownSessions?: readonly SortieSession[];
  },
): Promise<{
  ok: boolean;
  title: string;
  command: string;
  requiresConfirmation: boolean;
  message: string;
}> {
  if (input.action === "launch") {
    if (!VALID_BACKENDS.has(input.backend)) {
      return {
        ok: false,
        title: "",
        command: "",
        requiresConfirmation: false,
        message: "Choose a valid Sortie backend: grok, runpod, ssh, or provider.",
      };
    }
    if (!PROFILE_RE.test(input.profile)) {
      return {
        ok: false,
        title: "",
        command: "",
        requiresConfirmation: false,
        message: "Invalid Sortie launch profile name.",
      };
    }
    const args = ["run", "--detach", `--backend=${input.backend}`, input.profile];
    const title = `Sortie launch - ${input.profile}`;
    const command = `sortie ${args.join(" ")}`;
    if (input.dryRun || !input.confirm) {
      return { ok: input.dryRun === true, title, command, requiresConfirmation: true,
        message: input.dryRun ? "Would run " + command : "Confirm Sortie launch." };
    }
    await deps.createTerminal({ name: title, command: "sortie", args });
    return {
      ok: true,
      title,
      command,
      requiresConfirmation: false,
      message: `Started Sortie launch terminal (${command}).`,
    };
  }

  const sessionId = input.sessionId.trim();
  if (!SESSION_ID_RE.test(sessionId)) {
    return {
      ok: false,
      title: "",
      command: "",
      requiresConfirmation: false,
      message: "Provide a valid Sortie session ID (YYYYMMDD-HHMMSS).",
    };
  }

  const matchedSession = deps.knownSessions?.find((s) => s.id === sessionId);
  const expectedConfirm = matchedSession?.name || sessionId;

  const canWakeMachine = input.action === "resume" || input.action === "attach";
  if (canWakeMachine && !input.dryRun && !input.confirm) {
    return { ok: false, title: "", command: "", requiresConfirmation: true,
      message: "Confirm before connecting to or resuming a Sortie machine." };
  }
  if (DESTRUCTIVE_ACTIONS.has(input.action)) {
    const confirmed =
      input.confirm &&
      (input.confirmation.trim() === expectedConfirm || input.confirmation.trim() === sessionId);
    if (!confirmed && !input.dryRun) {
      return {
        ok: false,
        title: "",
        command: `sortie ${SESSION_COMMANDS[input.action].args.join(" ")} ${sessionId}`,
        requiresConfirmation: true,
        message: `Confirm before running destructive Sortie action "${input.action}". Re-run with confirm: true and confirmation: "${expectedConfirm}".`,
      };
    }
  }

  if (
    input.action === "resume" &&
    matchedSession &&
    matchedSession.backend &&
    !["grok", "runpod"].includes(matchedSession.backend)
  ) {
    return {
      ok: false,
      title: "",
      command: "",
      requiresConfirmation: false,
      message: `Backend "${matchedSession.backend}" does not support resuming machines.`,
    };
  }

  const spec = SESSION_COMMANDS[input.action];
  const args = [...spec.args, sessionId];
  const label = matchedSession?.name || sessionId;
  const title = `Sortie - ${spec.title} - ${label}`;
  const command = `sortie ${args.join(" ")}`;
  if (input.dryRun) return { ok: true, title, command, requiresConfirmation: canWakeMachine || DESTRUCTIVE_ACTIONS.has(input.action), message: "Would run " + command };
  await deps.createTerminal({ name: title, command: "sortie", args });
  return {
    ok: true,
    title,
    command,
    requiresConfirmation: false,
    message: `Started terminal for ${command}.`,
  };
}
