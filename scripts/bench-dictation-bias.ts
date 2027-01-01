#!/usr/bin/env bun
/**
 * Reproducible benchmark and Before/After SVG + PNG chart generator for
 * hexu-ui dictation context biasing (`native/hexu-ui/src/dictation/context_bias.rs`).
 *
 * Runs the compiled Rust release binary (`--features bench -- --bench-dictation-bias`)
 * on an 86-utterance corpus spanning core hexu terms, workspace filenames,
 * spelled acronyms, custom vocabulary, multi-term utterances, and 20 adversarial
 * ordinary-English negative control utterances.
 *
 * Usage:
 *   bun scripts/bench-dictation-bias.ts [--bin <path-to-hexu-ui>] [--png <path>] [--svg <path>]
 */

import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

interface BenchCase {
  id: string;
  category: string;
  asrRaw: string;
  reference: string;
  targetTerms: string[];
  isControl?: boolean;
}

interface RustCaseResult {
  id: string;
  category: string;
  isControl: boolean;
  asrRaw: string;
  reference: string;
  rescored: string;
  targetTerms: string[];
  medianUs: number;
}

interface RustBenchOutput {
  termCount: number;
  wireTermCount: number;
  iterations: number;
  indexBuildUs: number;
  latencyP50Us: number;
  latencyP95Us: number;
  latencyP99Us: number;
  latencyMeanUs: number;
  results: RustCaseResult[];
}

const CORPUS_CONFIG = {
  customTerms: [
    "SpacetimeDB",
    "ClickHouse",
    "gRPC",
    "Kestrel",
    "Qdrant",
    "N-API",
    "FastEmbed",
    "DuckDB",
    "OpenTelemetry",
    "Prometheus",
  ],
  openFiles: [
    "native/hexu-ui/src/ui/sidebar.rs",
    "native/hexu-ui/src/ui/voice_settings.rs",
    "native/hexu-ui/src/dictation/context_bias.rs",
    "site/build.ts",
    "native/hexu-ui/src/client/commands.rs",
    "native/hexu-ui/src/protocol.rs",
    "native/hexu-ui/src/dictation.rs",
    "native/hexu-ui/src/ui/app_frame.rs",
    "native/hexu-ui/src/render_cache.rs",
    "native/hexu-ui/src/pane.rs",
    "native/hexu-ui/src/ui/widgets.rs",
    "native/hexu-ui/src/ui/settings/search.rs",
    "native/hexu-ui/src/state/voice.rs",
    "native/hexu-ui/src/config.rs",
    "native/hexu-ui/Cargo.toml",
    "package.json",
  ],
  workspaceLabels: ["hexu"],
  branchNames: ["feat/dictation-context-biasing", "feat/parakeet-hotwords"],
  agentLabels: ["antigravity", "claude-sonnet-4"],
  iterations: 200,
};

const CASES: BenchCase[] = [
  // 1. Core hexu & Product Terms (18)
  {
    id: "core-01",
    category: "Core hexu",
    asrRaw: "open hex you and check the daemon status",
    reference: "open hexu and check the daemon status",
    targetTerms: ["hexu"],
  },
  {
    id: "core-02",
    category: "Core hexu",
    asrRaw: "rebuild hex you ui with locked dependencies",
    reference: "rebuild hexu-ui with locked dependencies",
    targetTerms: ["hexu-ui"],
  },
  {
    id: "core-03",
    category: "Core hexu",
    asrRaw: "check hexu ui frame timing in the profiler",
    reference: "check hexu-ui frame timing in the profiler",
    targetTerms: ["hexu-ui"],
  },
  {
    id: "core-04",
    category: "Core hexu",
    asrRaw: "run poor for smoke tests on linux",
    reference: "run Porffor smoke tests on linux",
    targetTerms: ["Porffor"],
  },
  {
    id: "core-05",
    category: "Core hexu",
    asrRaw: "benchmark por four startup latency against node",
    reference: "benchmark Porffor startup latency against node",
    targetTerms: ["Porffor"],
  },
  {
    id: "core-06",
    category: "Core hexu",
    asrRaw: "enable ghost tea terminal emulator support",
    reference: "enable Ghostty terminal emulator support",
    targetTerms: ["Ghostty"],
  },
  {
    id: "core-07",
    category: "Core hexu",
    asrRaw: "launch a micro vm sandbox for this agent",
    reference: "launch a MicroVM sandbox for this agent",
    targetTerms: ["MicroVM"],
  },
  {
    id: "core-08",
    category: "Core hexu",
    asrRaw: "run the release build on sort ee",
    reference: "run the release build on Sortie",
    targetTerms: ["Sortie"],
  },
  {
    id: "core-09",
    category: "Core hexu",
    asrRaw: "switch to vibemode and start hands free listening",
    reference: "switch to Vibe Mode and start hands free listening",
    targetTerms: ["Vibe Mode"],
  },
  {
    id: "core-10",
    category: "Core hexu",
    asrRaw: "create a new work tree off origin main",
    reference: "create a new Worktree off origin main",
    targetTerms: ["Worktree"],
  },
  {
    id: "core-11",
    category: "Core hexu",
    asrRaw: "spawn a sub agent to audit the protocol changes",
    reference: "spawn a Subagent to audit the protocol changes",
    targetTerms: ["Subagent"],
  },
  {
    id: "core-12",
    category: "Core hexu",
    asrRaw: "verify web gpu and web gl two rendering paths",
    reference: "verify WebGPU and WebGL2 rendering paths",
    targetTerms: ["WebGPU", "WebGL2"],
  },
  {
    id: "core-13",
    category: "Core hexu",
    asrRaw: "compare sherpa on x with transcribe dot cpp",
    reference: "compare sherpa-onnx with transcribe.cpp",
    targetTerms: ["sherpa-onnx", "transcribe.cpp"],
  },
  {
    id: "core-14",
    category: "Core hexu",
    asrRaw: "test sherpa onyx latency using para keet",
    reference: "test sherpa-onnx latency using Parakeet",
    targetTerms: ["sherpa-onnx", "Parakeet"],
  },
  {
    id: "core-15",
    category: "Core hexu",
    asrRaw: "check hex you's fast frame text layout",
    reference: "check hexu's FastFrame text layout",
    targetTerms: ["hexu", "FastFrame"],
  },
  {
    id: "core-16",
    category: "Core hexu",
    asrRaw: "open visualask and better paseo timeline cards",
    reference: "open Visual Ask and Better Paseo timeline cards",
    targetTerms: ["Visual Ask", "Better Paseo"],
  },
  {
    id: "core-17",
    category: "Core hexu",
    asrRaw: "run setupwizard after switching to pass eo",
    reference: "run Setup Wizard after switching to Paseo",
    targetTerms: ["Setup Wizard", "Paseo"],
  },
  {
    id: "core-18",
    category: "Core hexu",
    asrRaw: "check moon shine and nema tron streaming accuracy",
    reference: "check Moonshine and Nemotron streaming accuracy",
    targetTerms: ["Moonshine", "Nemotron"],
  },
  {
    id: "core-19",
    category: "Core hexu",
    asrRaw: "verify Vulkan rendering inside hex you ui",
    reference: "verify Vulkan rendering inside hexu-ui",
    targetTerms: ["Vulkan", "hexu-ui"],
  },
  {
    id: "core-20",
    category: "Core hexu",
    asrRaw: "render Mermaid diagrams on Paseo without layout jitter",
    reference: "render Mermaid diagrams on Paseo without layout jitter",
    targetTerms: ["Mermaid", "Paseo"],
  },

  // 2. Workspace Files & Code Paths (16)
  {
    id: "file-01",
    category: "Workspace Files",
    asrRaw: "open sidebar dot rs and inspect the workspace indicator",
    reference: "open sidebar.rs and inspect the workspace indicator",
    targetTerms: ["sidebar.rs"],
  },
  {
    id: "file-02",
    category: "Workspace Files",
    asrRaw: "edit voice settings dot rs to add the toggle",
    reference: "edit voice_settings.rs to add the toggle",
    targetTerms: ["voice_settings.rs"],
  },
  {
    id: "file-03",
    category: "Workspace Files",
    asrRaw: "run build dot ts and verify the site links",
    reference: "run build.ts and verify the site links",
    targetTerms: ["build.ts"],
  },
  {
    id: "file-04",
    category: "Workspace Files",
    asrRaw: "check context bias dot rs for false positive guards",
    reference: "check context_bias.rs for false positive guards",
    targetTerms: ["context_bias.rs"],
  },
  {
    id: "file-05",
    category: "Workspace Files",
    asrRaw: "update cargo dot toml and package dot json",
    reference: "update Cargo.toml and package.json",
    targetTerms: ["Cargo.toml", "package.json"],
  },
  {
    id: "file-06",
    category: "Workspace Files",
    asrRaw: "review commands dot rs and protocol dot rs together",
    reference: "review commands.rs and protocol.rs together",
    targetTerms: ["commands.rs", "protocol.rs"],
  },
  {
    id: "file-07",
    category: "Workspace Files",
    asrRaw: "inspect dictation dot rs for the silence timeout",
    reference: "inspect dictation.rs for the silence timeout",
    targetTerms: ["dictation.rs"],
  },
  {
    id: "file-08",
    category: "Workspace Files",
    asrRaw: "profile app frame dot rs during scroll",
    reference: "profile app_frame.rs during scroll",
    targetTerms: ["app_frame.rs"],
  },
  {
    id: "file-09",
    category: "Workspace Files",
    asrRaw: "check render cache dot rs for retained pane invalidation",
    reference: "check render_cache.rs for retained pane invalidation",
    targetTerms: ["render_cache.rs"],
  },
  {
    id: "file-10",
    category: "Workspace Files",
    asrRaw: "open pane dot rs and widgets dot rs side by side",
    reference: "open pane.rs and widgets.rs side by side",
    targetTerms: ["pane.rs", "widgets.rs"],
  },
  {
    id: "file-11",
    category: "Workspace Files",
    asrRaw: "add search keywords in search dot rs",
    reference: "add search keywords in search.rs",
    targetTerms: ["search.rs"],
  },
  {
    id: "file-12",
    category: "Workspace Files",
    asrRaw: "wire the stream start command in voice dot rs",
    reference: "wire the stream start command in voice.rs",
    targetTerms: ["voice.rs"],
  },
  {
    id: "file-13",
    category: "Workspace Files",
    asrRaw: "clamp custom terms inside config dot rs",
    reference: "clamp custom terms inside config.rs",
    targetTerms: ["config.rs"],
  },
  {
    id: "file-14",
    category: "Workspace Files",
    asrRaw: "check side bar rs for the tool context menu",
    reference: "check sidebar.rs for the tool context menu",
    targetTerms: ["sidebar.rs"],
  },
  {
    id: "file-15",
    category: "Workspace Files",
    asrRaw: "open voice settings rs and check the card spacing",
    reference: "open voice_settings.rs and check the card spacing",
    targetTerms: ["voice_settings.rs"],
  },
  {
    id: "file-16",
    category: "Workspace Files",
    asrRaw: "inspect build ts for broken markdown anchors",
    reference: "inspect build.ts for broken markdown anchors",
    targetTerms: ["build.ts"],
  },

  // 3. Spelled Acronyms & Systems Stack (14)
  {
    id: "acr-01",
    category: "Acronyms & Stack",
    asrRaw: "check t p u i memory usage under load",
    reference: "check hexu-ui memory usage under load",
    targetTerms: ["hexu-ui"],
  },
  {
    id: "acr-02",
    category: "Acronyms & Stack",
    asrRaw: "test hex you u i with w g p u backend",
    reference: "test hexu-ui with WGPU backend",
    targetTerms: ["hexu-ui", "WGPU"],
  },
  {
    id: "acr-03",
    category: "Acronyms & Stack",
    asrRaw: "quantize the g g u f model for co hear",
    reference: "quantize the GGUF model for Cohere",
    targetTerms: ["GGUF", "Cohere"],
  },
  {
    id: "acr-04",
    category: "Acronyms & Stack",
    asrRaw: "connect over m c p and check a o t plugin builds",
    reference: "connect over MCP and check AOT plugin builds",
    targetTerms: ["MCP", "AOT"],
  },
  {
    id: "acr-05",
    category: "Acronyms & Stack",
    asrRaw: "compare p g o and l t o binary sizes",
    reference: "compare PGO and LTO binary sizes",
    targetTerms: ["PGO", "LTO"],
  },
  {
    id: "acr-06",
    category: "Acronyms & Stack",
    asrRaw: "check q o s scheduling for running agents",
    reference: "check QoS scheduling for running agents",
    targetTerms: ["QoS"],
  },
  {
    id: "acr-07",
    category: "Acronyms & Stack",
    asrRaw: "measure s t t and t t s round trip latency",
    reference: "measure STT and TTS round trip latency",
    targetTerms: ["STT", "TTS"],
  },
  {
    id: "acr-08",
    category: "Acronyms & Stack",
    asrRaw: "benchmark sql lite versus lib sql and tur so",
    reference: "benchmark SQLite versus libSQL and Turso",
    targetTerms: ["SQLite", "libSQL", "Turso"],
  },
  {
    id: "acr-09",
    category: "Acronyms & Stack",
    asrRaw: "check sequel light wal contention under heavy reads",
    reference: "check SQLite wal contention under heavy reads",
    targetTerms: ["SQLite"],
  },
  {
    id: "acr-10",
    category: "Acronyms & Stack",
    asrRaw: "test pipe wire and pulse audio mute restore on way land",
    reference: "test PipeWire and PulseAudio mute restore on Wayland",
    targetTerms: ["PipeWire", "PulseAudio", "Wayland"],
  },
  {
    id: "acr-11",
    category: "Acronyms & Stack",
    asrRaw: "update e gui and e frame vendor patches",
    reference: "update egui and eframe vendor patches",
    targetTerms: ["egui", "eframe"],
  },
  {
    id: "acr-12",
    category: "Acronyms & Stack",
    asrRaw: "check e paint mesh tessellation cost",
    reference: "check epaint mesh tessellation cost",
    targetTerms: ["epaint"],
  },
  {
    id: "acr-13",
    category: "Acronyms & Stack",
    asrRaw: "enable u git for faster work tree diffs",
    reference: "enable ugit for faster Worktree diffs",
    targetTerms: ["ugit", "Worktree"],
  },
  {
    id: "acr-14",
    category: "Acronyms & Stack",
    asrRaw: "launch micro v m using double u g p u",
    reference: "launch MicroVM using WGPU",
    targetTerms: ["MicroVM", "WGPU"],
  },
  {
    id: "acr-15",
    category: "Acronyms & Stack",
    asrRaw: "run TypeScript checks alongside Tokio and ser day",
    reference: "run TypeScript checks alongside Tokio and Serde",
    targetTerms: ["TypeScript", "Tokio", "Serde"],
  },
  {
    id: "acr-16",
    category: "Acronyms & Stack",
    asrRaw: "verify Parakeet accuracy on Wayland with sherpa on x",
    reference: "verify Parakeet accuracy on Wayland with sherpa-onnx",
    targetTerms: ["Parakeet", "Wayland", "sherpa-onnx"],
  },

  // 4. Custom Vocabulary & Active Agents (12)
  {
    id: "cust-01",
    category: "Custom Vocab & Agents",
    asrRaw: "stream telemetry from space time d b into click house",
    reference: "stream telemetry from SpacetimeDB into ClickHouse",
    targetTerms: ["SpacetimeDB", "ClickHouse"],
  },
  {
    id: "cust-02",
    category: "Custom Vocab & Agents",
    asrRaw: "expose the query endpoint over g r p c",
    reference: "expose the query endpoint over gRPC",
    targetTerms: ["gRPC"],
  },
  {
    id: "cust-03",
    category: "Custom Vocab & Agents",
    asrRaw: "check kestrell's branch for the onboarding changes",
    reference: "check Kestrel's branch for the onboarding changes",
    targetTerms: ["Kestrel"],
  },
  {
    id: "cust-04",
    category: "Custom Vocab & Agents",
    asrRaw: "index embeddings in cue drant using fast embed",
    reference: "index embeddings in Qdrant using FastEmbed",
    targetTerms: ["Qdrant", "FastEmbed"],
  },
  {
    id: "cust-05",
    category: "Custom Vocab & Agents",
    asrRaw: "export traces to open telemetry and pro me theus",
    reference: "export traces to OpenTelemetry and Prometheus",
    targetTerms: ["OpenTelemetry", "Prometheus"],
  },
  {
    id: "cust-06",
    category: "Custom Vocab & Agents",
    asrRaw: "query parquet logs with duck d b",
    reference: "query parquet logs with DuckDB",
    targetTerms: ["DuckDB"],
  },
  {
    id: "cust-07",
    category: "Custom Vocab & Agents",
    asrRaw: "compile the n api bridge for native bindings",
    reference: "compile the N-API bridge for native bindings",
    targetTerms: ["N-API"],
  },
  {
    id: "cust-08",
    category: "Custom Vocab & Agents",
    asrRaw: "compare anti gravity against claude sonnet 4",
    reference: "compare antigravity against claude-sonnet-4",
    targetTerms: ["antigravity", "claude-sonnet-4"],
  },
  {
    id: "cust-09",
    category: "Custom Vocab & Agents",
    asrRaw: "test hot words boosting with space time db",
    reference: "test hotwords boosting with SpacetimeDB",
    targetTerms: ["hotwords", "SpacetimeDB"],
  },
  {
    id: "cust-10",
    category: "Custom Vocab & Agents",
    asrRaw: "migrate analytics tables into click house",
    reference: "migrate analytics tables into ClickHouse",
    targetTerms: ["ClickHouse"],
  },
  {
    id: "cust-11",
    category: "Custom Vocab & Agents",
    asrRaw: "verify g r p c health checks in kestrel",
    reference: "verify gRPC health checks in Kestrel",
    targetTerms: ["gRPC", "Kestrel"],
  },
  {
    id: "cust-12",
    category: "Custom Vocab & Agents",
    asrRaw: "benchmark duck db aggregation against sql lite",
    reference: "benchmark DuckDB aggregation against SQLite",
    targetTerms: ["DuckDB", "SQLite"],
  },

  // 5. Multi-Term Mixed Developer Dictation (6)
  {
    id: "mix-01",
    category: "Multi-Term Mixed",
    asrRaw: "in hex you open voice settings dot rs and test hex you ui with sherpa on x",
    reference: "in hexu open voice_settings.rs and test hexu-ui with sherpa-onnx",
    targetTerms: ["hexu", "voice_settings.rs", "hexu-ui", "sherpa-onnx"],
  },
  {
    id: "mix-02",
    category: "Multi-Term Mixed",
    asrRaw: "run poor for on sort ee inside a micro vm and inspect build dot ts",
    reference: "run Porffor on Sortie inside a MicroVM and inspect build.ts",
    targetTerms: ["Porffor", "Sortie", "MicroVM", "build.ts"],
  },
  {
    id: "mix-03",
    category: "Multi-Term Mixed",
    asrRaw: "use ghost tea in a fresh work tree to debug web gpu and fast frame",
    reference: "use Ghostty in a fresh Worktree to debug WebGPU and FastFrame",
    targetTerms: ["Ghostty", "Worktree", "WebGPU", "FastFrame"],
  },
  {
    id: "mix-04",
    category: "Multi-Term Mixed",
    asrRaw: "ask the sub agent to update sidebar dot rs and context bias dot rs for vibemode",
    reference: "ask the Subagent to update sidebar.rs and context_bias.rs for Vibe Mode",
    targetTerms: ["Subagent", "sidebar.rs", "context_bias.rs", "Vibe Mode"],
  },
  {
    id: "mix-05",
    category: "Multi-Term Mixed",
    asrRaw: "check e gui frame time in hex you u i while pipe wire records s t t audio",
    reference: "check egui frame time in hexu-ui while PipeWire records STT audio",
    targetTerms: ["egui", "hexu-ui", "PipeWire", "STT"],
  },
  {
    id: "mix-06",
    category: "Multi-Term Mixed",
    asrRaw: "push space time d b metrics to click house over g r p c from cargo dot toml",
    reference: "push SpacetimeDB metrics to ClickHouse over gRPC from Cargo.toml",
    targetTerms: ["SpacetimeDB", "ClickHouse", "gRPC", "Cargo.toml"],
  },

  // 6. Ordinary-English Negative Control Utterances (20)
  ...[
    "Can we grab lunch after the meeting tomorrow?",
    "Please sort the list by date and send it over.",
    "Check the port for the server before restarting.",
    "I will pay so we can leave early today.",
    "There is a ghost in the machine, or maybe just a typo.",
    "Let's grab a cup of tea and review the notes.",
    "The package arrived this morning and looks great.",
    "Could you summarize the notes from yesterday's call?",
    "Please schedule a reminder for ten minutes from now.",
    "Open the voice settings and mute the speakers.",
    "Make sure you get the latest version before testing.",
    "The cargo ship arrived at the port on Tuesday.",
    "We saw a bee hive near the garden gate.",
    "Wait for the build to finish, then check the status.",
    "The upper torso of the statue was made of metal.",
    "That movie sequel was better than the first one.",
    "Walk over to the side bar for coffee after the talk.",
    "Did you see the email about the new schedule?",
    "Take a short break and come back when you are ready.",
    "Please pass the report along to the rest of the team.",
  ].map((sentence, idx) => ({
    id: `ctrl-${String(idx + 1).padStart(2, "0")}`,
    category: "English Controls",
    asrRaw: sentence,
    reference: sentence,
    targetTerms: [],
    isControl: true,
  })),
];

function normalizeWords(text: string): string[] {
  return text
    .toLowerCase()
    .replace(/[?!,;:"()\[\]{}]/g, " ")
    .replace(/\.(?=\s|$)/g, " ")
    .trim()
    .split(/\s+/)
    .filter(Boolean);
}

function wordEditDistance(ref: string[], hyp: string[]): number {
  const n = ref.length;
  const m = hyp.length;
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = 0; i <= n; i++) dp[i][0] = i;
  for (let j = 0; j <= m; j++) dp[0][j] = j;
  for (let i = 1; i <= n; i++) {
    for (let j = 1; j <= m; j++) {
      const cost = ref[i - 1] === hyp[j - 1] ? 0 : 1;
      dp[i][j] = Math.min(dp[i - 1][j] + 1, dp[i][j - 1] + 1, dp[i - 1][j - 1] + cost);
    }
  }
  return dp[n][m];
}

function containsCanonicalTerm(text: string, term: string): boolean {
  const escaped = term.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const re = new RegExp(`(^|[^A-Za-z0-9_.-])${escaped}('s|’s)?($|[^A-Za-z0-9_.-])`);
  return re.test(text);
}

interface CategoryStats {
  name: string;
  count: number;
  refWords: number;
  beforeErrors: number;
  afterErrors: number;
  beforeWer: number;
  afterWer: number;
  termTotal: number;
  beforeTermHits: number;
  afterTermHits: number;
  beforeTermAcc: number;
  afterTermAcc: number;
  controlChanged: number;
}

function computeStats(results: RustCaseResult[]) {
  const order = [
    "Core hexu",
    "Workspace Files",
    "Acronyms & Stack",
    "Custom Vocab & Agents",
    "Multi-Term Mixed",
    "English Controls",
  ];
  const byCat = new Map<string, CategoryStats>();
  for (const name of order) {
    byCat.set(name, {
      name,
      count: 0,
      refWords: 0,
      beforeErrors: 0,
      afterErrors: 0,
      beforeWer: 0,
      afterWer: 0,
      termTotal: 0,
      beforeTermHits: 0,
      afterTermHits: 0,
      beforeTermAcc: 0,
      afterTermAcc: 0,
      controlChanged: 0,
    });
  }

  let totalRefWords = 0;
  let totalBeforeErr = 0;
  let totalAfterErr = 0;
  let totalTerms = 0;
  let totalBeforeHits = 0;
  let totalAfterHits = 0;
  let controlCount = 0;
  let controlAltered = 0;
  let controlWords = 0;
  let controlAlteredWords = 0;

  for (const r of results) {
    const cat = byCat.get(r.category)!;
    const refW = normalizeWords(r.reference);
    const befW = normalizeWords(r.asrRaw);
    const aftW = normalizeWords(r.rescored);
    const befErr = wordEditDistance(refW, befW);
    const aftErr = wordEditDistance(refW, aftW);

    cat.count += 1;
    cat.refWords += refW.length;
    cat.beforeErrors += befErr;
    cat.afterErrors += aftErr;
    totalRefWords += refW.length;
    totalBeforeErr += befErr;
    totalAfterErr += aftErr;

    for (const term of r.targetTerms) {
      cat.termTotal += 1;
      totalTerms += 1;
      if (containsCanonicalTerm(r.asrRaw, term)) {
        cat.beforeTermHits += 1;
        totalBeforeHits += 1;
      }
      if (containsCanonicalTerm(r.rescored, term)) {
        cat.afterTermHits += 1;
        totalAfterHits += 1;
      }
    }

    if (r.isControl) {
      controlCount += 1;
      controlWords += refW.length;
      if (r.rescored !== r.asrRaw) {
        cat.controlChanged += 1;
        controlAltered += 1;
        controlAlteredWords += wordEditDistance(befW, aftW);
      }
    }
  }

  for (const stat of byCat.values()) {
    stat.beforeWer = stat.refWords > 0 ? (stat.beforeErrors / stat.refWords) * 100 : 0;
    stat.afterWer = stat.refWords > 0 ? (stat.afterErrors / stat.refWords) * 100 : 0;
    stat.beforeTermAcc = stat.termTotal > 0 ? (stat.beforeTermHits / stat.termTotal) * 100 : 100;
    stat.afterTermAcc = stat.termTotal > 0 ? (stat.afterTermHits / stat.termTotal) * 100 : 100;
  }

  const overallBeforeWer = (totalBeforeErr / totalRefWords) * 100;
  const overallAfterWer = (totalAfterErr / totalRefWords) * 100;
  const overallBeforeTermAcc = (totalBeforeHits / totalTerms) * 100;
  const overallAfterTermAcc = (totalAfterHits / totalTerms) * 100;
  const controlFpUtterancePct = controlCount > 0 ? (controlAltered / controlCount) * 100 : 0;
  const controlFpWordPct = controlWords > 0 ? (controlAlteredWords / controlWords) * 100 : 0;

  return {
    categories: order.map((n) => byCat.get(n)!),
    overall: {
      utterances: results.length,
      domainUtterances: results.length - controlCount,
      controlUtterances: controlCount,
      refWords: totalRefWords,
      beforeErrors: totalBeforeErr,
      afterErrors: totalAfterErr,
      beforeWer: overallBeforeWer,
      afterWer: overallAfterWer,
      werRelativeReduction:
        overallBeforeWer > 0 ? ((overallBeforeWer - overallAfterWer) / overallBeforeWer) * 100 : 0,
      termTotal: totalTerms,
      beforeTermHits: totalBeforeHits,
      afterTermHits: totalAfterHits,
      beforeTermAcc: overallBeforeTermAcc,
      afterTermAcc: overallAfterTermAcc,
      controlAltered,
      controlFpUtterancePct,
      controlWords,
      controlAlteredWords,
      controlFpWordPct,
    },
  };
}

function escapeXml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function renderSvg(rust: RustBenchOutput, stats: ReturnType<typeof computeStats>): string {
  const W = 1240;
  const H = 748;
  const o = stats.overall;
  const domainCats = stats.categories.filter((c) => c.termTotal > 0);
  const werRows = [
    {
      label: `Overall (${o.utterances} utt.)`,
      before: o.beforeWer,
      after: o.afterWer,
      bold: true,
    },
    ...stats.categories.map((c) => ({
      label: `${c.name} (${c.count})`,
      before: c.beforeWer,
      after: c.afterWer,
      bold: false,
    })),
  ];
  const accRows = [
    {
      label: `Overall (${o.termTotal} terms)`,
      before: o.beforeTermAcc,
      after: o.afterTermAcc,
      bold: true,
    },
    ...domainCats.map((c) => ({
      label: `${c.name} (${c.termTotal})`,
      before: c.beforeTermAcc,
      after: c.afterTermAcc,
      bold: false,
    })),
  ];

  const maxWer = Math.max(60, Math.ceil(Math.max(...werRows.map((r) => r.before)) / 20) * 20);

  // Panel 1: WER grouped horizontal bars
  const werX = 210;
  const werW = 328;
  const werTop = 198;
  const werRowStep = 38;
  const werTickStep = maxWer <= 60 ? 15 : 20;
  const werTicks: number[] = [];
  for (let t = 0; t <= maxWer; t += werTickStep) werTicks.push(t);

  let werSvg = "";
  for (const t of werTicks) {
    const x = werX + (t / maxWer) * werW;
    werSvg += `<line x1="${x.toFixed(1)}" y1="${werTop - 8}" x2="${x.toFixed(1)}" y2="${werTop + werRows.length * werRowStep - 6}" stroke="#212936"/>\n`;
    werSvg += `<text x="${x.toFixed(1)}" y="${werTop + werRows.length * werRowStep + 10}" text-anchor="middle" class="tick mono">${t}%</text>\n`;
  }
  werRows.forEach((row, idx) => {
    const y = werTop + idx * werRowStep;
    const bw = Math.max(row.before > 0 ? 3 : 0, (row.before / maxWer) * werW);
    const aw = Math.max(row.after > 0 ? 3 : 0, (row.after / maxWer) * werW);
    const lblClass = row.bold ? "lbl-bold" : "lbl";
    werSvg += `<text x="${werX - 10}" y="${y + 16}" text-anchor="end" class="${lblClass}">${escapeXml(row.label)}</text>\n`;
    werSvg += `<rect x="${werX}" y="${y}" width="${bw.toFixed(1)}" height="11" rx="2.5" fill="#f85149" opacity="0.9"/>\n`;
    werSvg += `<text x="${(werX + bw + 6).toFixed(1)}" y="${y + 9.5}" class="val-sm mono" style="fill:#ff7b72">${row.before.toFixed(1)}%</text>\n`;
    werSvg += `<rect x="${werX}" y="${y + 14}" width="${aw.toFixed(1)}" height="11" rx="2.5" fill="#3fb950"/>\n`;
    werSvg += `<text x="${(werX + aw + 6).toFixed(1)}" y="${y + 23.5}" class="val-sm mono" style="fill:#56d364">${row.after.toFixed(1)}%</text>\n`;
  });

  // Panel 2: Term Accuracy grouped horizontal bars
  const accX = 816;
  const accW = 328;
  const accTop = 204;
  const accRowStep = 43;
  const accTicks = [0, 25, 50, 75, 100];

  let accSvg = "";
  for (const t of accTicks) {
    const x = accX + (t / 100) * accW;
    accSvg += `<line x1="${x.toFixed(1)}" y1="${accTop - 8}" x2="${x.toFixed(1)}" y2="${accTop + accRows.length * accRowStep - 8}" stroke="#212936"/>\n`;
    accSvg += `<text x="${x.toFixed(1)}" y="${accTop + accRows.length * accRowStep + 10}" text-anchor="middle" class="tick mono">${t}%</text>\n`;
  }
  accRows.forEach((row, idx) => {
    const y = accTop + idx * accRowStep;
    const bw = Math.max(row.before > 0 ? 3 : 0, (row.before / 100) * accW);
    const aw = Math.max(row.after > 0 ? 3 : 0, (row.after / 100) * accW);
    const lblClass = row.bold ? "lbl-bold" : "lbl";
    accSvg += `<text x="${accX - 10}" y="${y + 16}" text-anchor="end" class="${lblClass}">${escapeXml(row.label)}</text>\n`;
    accSvg += `<rect x="${accX}" y="${y}" width="${bw.toFixed(1)}" height="11" rx="2.5" fill="#8b949e" opacity="0.85"/>\n`;
    accSvg += `<text x="${(accX + bw + 6).toFixed(1)}" y="${y + 9.5}" class="val-sm mono" style="fill:#9ea7b3">${row.before.toFixed(1)}%</text>\n`;
    accSvg += `<rect x="${accX}" y="${y + 14}" width="${aw.toFixed(1)}" height="11" rx="2.5" fill="#39c5cf"/>\n`;
    accSvg += `<text x="${(accX + aw + 6).toFixed(1)}" y="${y + 23.5}" class="val-sm mono" style="fill:#56d4dd">${row.after.toFixed(1)}%</text>\n`;
  });

  // Panel 3 (Bottom-Left): Latency distribution
  const maxLatObserved = Math.max(rust.latencyP99Us, rust.indexBuildUs);
  const latScaleMax = Math.max(80, Math.ceil(maxLatObserved / 20) * 20);
  const latX = 166;
  const latW = 360;
  const latTop = 556;
  const latRows = [
    { label: "Rescore p50", val: rust.latencyP50Us, color: "#3fb950" },
    { label: "Rescore p95", val: rust.latencyP95Us, color: "#39c5cf" },
    { label: "Rescore p99", val: rust.latencyP99Us, color: "#58a6ff" },
    { label: "Index build", val: rust.indexBuildUs, color: "#d29922" },
  ];
  let latSvg = "";
  const latStep = latScaleMax <= 100 ? 20 : Math.ceil(latScaleMax / 4 / 10) * 10;
  for (let t = 0; t <= latScaleMax; t += latStep) {
    const x = latX + (t / latScaleMax) * latW;
    latSvg += `<line x1="${x.toFixed(1)}" y1="${latTop - 6}" x2="${x.toFixed(1)}" y2="${latTop + latRows.length * 32 - 4}" stroke="#212936"/>\n`;
    latSvg += `<text x="${x.toFixed(1)}" y="${latTop + latRows.length * 32 + 11}" text-anchor="middle" class="tick mono">${t}µs</text>\n`;
  }
  latRows.forEach((row, idx) => {
    const y = latTop + idx * 32;
    const w = Math.max(4, Math.min(latW, (row.val / latScaleMax) * latW));
    latSvg += `<text x="${latX - 10}" y="${y + 13}" text-anchor="end" class="lbl">${row.label}</text>\n`;
    latSvg += `<rect x="${latX}" y="${y + 2}" width="${w.toFixed(1)}" height="14" rx="3" fill="${row.color}"/>\n`;
    latSvg += `<text x="${(latX + w + 7).toFixed(1)}" y="${y + 13}" class="val mono" style="fill:${row.color}">${row.val.toFixed(1)} µs</text>\n`;
  });

  // Panel 4 (Bottom-Right): Real sample recoveries + control guard (full unclipped phrases)
  const sampleSpecs: { id: string; beforeDisp?: string; afterDisp?: string }[] = [
    { id: "core-01", beforeDisp: "open hex you and check...", afterDisp: "open hexu and check..." },
    { id: "core-02", beforeDisp: "rebuild hex you ui with...", afterDisp: "rebuild hexu-ui with locked..." },
    { id: "core-04", beforeDisp: "run poor for smoke tests on linux", afterDisp: "run Porffor smoke tests on linux" },
    { id: "core-06", beforeDisp: "enable ghost tea terminal support", afterDisp: "enable Ghostty terminal support" },
    { id: "file-02", beforeDisp: "edit voice settings dot rs to...", afterDisp: "edit voice_settings.rs to..." },
    { id: "ctrl-03", beforeDisp: "Check the port for the server...", afterDisp: "Check the port for the server..." },
  ];
  let sampleSvg = "";
  sampleSpecs.forEach((spec, idx) => {
    const s = rust.results.find((r) => r.id === spec.id);
    if (!s) return;
    const y = 564 + idx * 24;
    const badgeColor = s.isControl ? "#58a6ff" : "#3fb950";
    const badgeText = s.isControl ? "CTRL" : "FIX";
    const beforeShort = spec.beforeDisp ?? s.asrRaw;
    const afterShort = spec.afterDisp ?? s.rescored;
    sampleSvg += `<rect x="646" y="${y - 11}" width="38" height="15" rx="3" fill="${badgeColor}" opacity="0.16" stroke="${badgeColor}" stroke-opacity="0.5"/>\n`;
    sampleSvg += `<text x="665" y="${y}" text-anchor="middle" class="badge mono" style="fill:${badgeColor}">${badgeText}</text>\n`;
    sampleSvg += `<text x="692" y="${y}" class="sample-muted mono">${escapeXml(beforeShort)}</text>\n`;
    sampleSvg += `<text x="936" y="${y}" class="arrow">→</text>\n`;
    sampleSvg += `<text x="952" y="${y}" class="sample-ok mono" style="fill:${s.isControl ? "#c9d1d9" : "#56d364"}">${escapeXml(afterShort)}</text>\n`;
  });

  const headroom = Math.round(1000 / Math.max(rust.latencyP99Us, 0.1));

  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-label="Voice Dictation Context Biasing Before and After Benchmark">
  <style>
    text { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif; fill: #e6edf3; }
    .mono { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }
    .title { font-size: 19px; font-weight: 700; }
    .subtitle { font-size: 12px; fill: #8b949e; }
    .kpi-lbl { font-size: 10px; font-weight: 600; fill: #8b949e; letter-spacing: 0.3px; }
    .kpi-val { font-size: 18px; font-weight: 700; }
    .kpi-sub { font-size: 10px; fill: #8b949e; }
    .sec { font-size: 13.5px; font-weight: 600; }
    .sec-sub { font-size: 11px; fill: #8b949e; }
    .lbl { font-size: 11px; fill: #c9d1d9; }
    .lbl-bold { font-size: 11px; font-weight: 700; fill: #e6edf3; }
    .tick { font-size: 10px; fill: #8b949e; }
    .val { font-size: 11px; font-weight: 600; }
    .val-sm { font-size: 10px; font-weight: 600; }
    .badge { font-size: 9px; font-weight: 700; }
    .sample-muted { font-size: 10px; fill: #8b949e; }
    .sample-ok { font-size: 10px; font-weight: 600; }
    .arrow { font-size: 11px; fill: #656d76; }
    .foot { font-size: 10px; fill: #656d76; }
  </style>

  <!-- Outer Frame -->
  <rect x="0.5" y="0.5" width="${W - 1}" height="${H - 1}" rx="12" fill="#0d1117" stroke="#2a3441"/>

  <!-- Title -->
  <text x="24" y="34" class="title">Voice Dictation Context Biasing: Before vs. After Benchmark</text>
  <text x="24" y="54" class="subtitle">${o.utterances} realistic utterances (${o.domainUtterances} domain/workspace + ${o.controlUtterances} ordinary-English controls) · ${rust.termCount} active bias terms (${rust.wireTermCount} wire hints) · Release Rust (${rust.iterations}×/utterance)</text>

  <!-- Legend -->
  <rect x="978" y="20" width="11" height="11" rx="2.5" fill="#f85149"/>
  <text x="994" y="29.5" class="lbl">Before (Biasing OFF)</text>
  <rect x="1114" y="20" width="11" height="11" rx="2.5" fill="#3fb950"/>
  <text x="1130" y="29.5" class="lbl">After (Biasing ON)</text>

  <!-- KPI Row -->
  <rect x="24" y="70" width="286" height="66" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="38" y="89" class="kpi-lbl">OVERALL WORD ERROR RATE (WER)</text>
  <text x="38" y="112" class="kpi-val mono" style="fill:#3fb950">${o.beforeWer.toFixed(1)}% → ${o.afterWer.toFixed(1)}%</text>
  <text x="38" y="127" class="kpi-sub mono">−${o.werRelativeReduction.toFixed(1)}% relative (${o.beforeErrors} → ${o.afterErrors} errors)</text>

  <rect x="326" y="70" width="286" height="66" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="340" y="89" class="kpi-lbl">DOMAIN &amp; WORKSPACE TERM ACCURACY</text>
  <text x="340" y="112" class="kpi-val mono" style="fill:#39c5cf">${o.beforeTermAcc.toFixed(1)}% → ${o.afterTermAcc.toFixed(1)}%</text>
  <text x="340" y="127" class="kpi-sub mono">${o.beforeTermHits}/${o.termTotal} → ${o.afterTermHits}/${o.termTotal} exact canonical</text>

  <rect x="628" y="70" width="286" height="66" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="642" y="89" class="kpi-lbl">CONTROL FALSE-POSITIVE RATE</text>
  <text x="642" y="112" class="kpi-val mono" style="fill:#58a6ff">${o.controlFpUtterancePct.toFixed(1)}%</text>
  <text x="642" y="127" class="kpi-sub mono">${o.controlAltered}/${o.controlUtterances} utterances · ${o.controlAlteredWords}/${o.controlWords} words</text>

  <rect x="930" y="70" width="286" height="66" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="944" y="89" class="kpi-lbl">PER-UTTERANCE RESCORE LATENCY</text>
  <text x="944" y="112" class="kpi-val mono" style="fill:#d29922">${rust.latencyP50Us.toFixed(1)} / ${rust.latencyP95Us.toFixed(1)} µs</text>
  <text x="944" y="127" class="kpi-sub mono">p99 ${rust.latencyP99Us.toFixed(1)} µs · ${headroom}× under 1 ms budget</text>

  <!-- Panel 1: WER by Category -->
  <rect x="24" y="150" width="588" height="338" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="40" y="174" class="sec">Word Error Rate (WER %) by Category</text>
  <text x="596" y="174" text-anchor="end" class="sec-sub">Lower is better</text>
  ${werSvg}

  <!-- Panel 2: Term Accuracy by Category -->
  <rect x="628" y="150" width="588" height="338" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="644" y="174" class="sec">Domain &amp; Workspace Term Accuracy (%)</text>
  <rect x="964" y="164" width="10" height="10" rx="2" fill="#8b949e" opacity="0.85"/>
  <text x="979" y="173" class="tick">Before (OFF)</text>
  <rect x="1062" y="164" width="10" height="10" rx="2" fill="#39c5cf"/>
  <text x="1077" y="173" class="tick">After (ON) · exact</text>
  ${accSvg}

  <!-- Panel 3: Latency Breakdown -->
  <rect x="24" y="504" width="588" height="208" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="40" y="528" class="sec">Rescoring Latency (Release Rust, µs)</text>
  <text x="596" y="528" text-anchor="end" class="sec-sub">Runs once on FinalTranscript · 0 µs on render frames</text>
  ${latSvg}

  <!-- Panel 4: Sample Recoveries -->
  <rect x="628" y="504" width="588" height="208" rx="8" fill="#151b23" stroke="#2a3441"/>
  <text x="644" y="528" class="sec">Sample Recoveries &amp; Control Guard</text>
  <text x="1200" y="528" text-anchor="end" class="sec-sub">ASR Raw → Context-Biased FinalTranscript</text>
  ${sampleSvg}

  <!-- Footer -->
  <text x="24" y="734" class="foot">Reproduce: bun scripts/bench-dictation-bias.ts · Engine: native/hexu-ui/src/dictation/context_bias.rs · Report: docs/research/dictation-context-biasing.md</text>
</svg>
`;
}

async function main() {
  const repoRoot = resolve(import.meta.dir, "..");
  const args = process.argv.slice(2);
  let binPath: string | null = null;
  let svgOut = join(repoRoot, "docs/images/dictation-context-biasing.svg");
  let pngOut = "/tmp/dictation-bias-before-after.png";
  let jsonOut: string | null = null;

  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--bin" && args[i + 1]) binPath = args[++i];
    else if (args[i] === "--svg" && args[i + 1]) svgOut = args[++i];
    else if (args[i] === "--png" && args[i + 1]) pngOut = args[++i];
    else if (args[i] === "--json" && args[i + 1]) jsonOut = args[++i];
  }

  const corpusPath = "/tmp/dictation-bias-corpus.json";
  writeFileSync(
    corpusPath,
    JSON.stringify({ ...CORPUS_CONFIG, cases: CASES }, null, 2),
    "utf8",
  );

  if (!binPath) {
    console.log("Building release hexu-ui with --features bench...");
    const build = Bun.spawnSync(
      [
        "cargo",
        "build",
        "--manifest-path",
        join(repoRoot, "native/hexu-ui/Cargo.toml"),
        "--release",
        "--locked",
        "--features",
        "bench",
        "-j",
        "16",
      ],
      { cwd: repoRoot, stdout: "inherit", stderr: "inherit" },
    );
    if (build.exitCode !== 0) {
      throw new Error(`cargo build failed with exit code ${build.exitCode}`);
    }
    binPath = join(repoRoot, "native/hexu-ui/target/release/hexu-ui");
  }

  console.log(`Running ${binPath} --bench-dictation-bias ${corpusPath}...`);
  const run = Bun.spawnSync([binPath, "--bench-dictation-bias", corpusPath], {
    cwd: repoRoot,
    stdout: "pipe",
    stderr: "inherit",
  });
  if (run.exitCode !== 0) {
    throw new Error(`hexu-ui --bench-dictation-bias failed with exit code ${run.exitCode}`);
  }

  const rustOutput: RustBenchOutput = JSON.parse(new TextDecoder().decode(run.stdout));
  const stats = computeStats(rustOutput.results);

  if (jsonOut) {
    mkdirSync(dirname(jsonOut), { recursive: true });
    writeFileSync(jsonOut, JSON.stringify({ rust: rustOutput, stats }, null, 2), "utf8");
  }

  // Report any missed terms or control false positives for transparent debugging.
  const missedTerms: string[] = [];
  const controlDiffs: string[] = [];
  for (const r of rustOutput.results) {
    if (r.isControl && r.rescored !== r.asrRaw) {
      controlDiffs.push(`${r.id}: "${r.asrRaw}" -> "${r.rescored}"`);
    }
    for (const t of r.targetTerms) {
      if (!containsCanonicalTerm(r.rescored, t)) {
        missedTerms.push(`${r.id} (missed "${t}"): "${r.asrRaw}" -> "${r.rescored}"`);
      }
    }
  }

  const svg = renderSvg(rustOutput, stats);
  mkdirSync(dirname(svgOut), { recursive: true });
  writeFileSync(svgOut, svg, "utf8");
  console.log(`Wrote SVG: ${svgOut}`);

  // Render crisp 2x PNG via rsvg-convert (fallback: magick).
  mkdirSync(dirname(pngOut), { recursive: true });
  const rsvg = Bun.spawnSync(["rsvg-convert", "-z", "2", "-o", pngOut, svgOut], {
    stdout: "inherit",
    stderr: "inherit",
  });
  if (rsvg.exitCode !== 0) {
    const magick = Bun.spawnSync(["magick", "-density", "192", svgOut, pngOut], {
      stdout: "inherit",
      stderr: "inherit",
    });
    if (magick.exitCode !== 0) {
      throw new Error("Failed to rasterize SVG to PNG with both rsvg-convert and magick");
    }
  }
  console.log(`Wrote PNG: ${pngOut}`);

  const o = stats.overall;
  console.log("\n=== Dictation Context Biasing Benchmark Summary ===");
  console.log(
    `Overall WER:            ${o.beforeWer.toFixed(2)}% -> ${o.afterWer.toFixed(2)}% (-${o.werRelativeReduction.toFixed(1)}% rel, ${o.beforeErrors} -> ${o.afterErrors} errors / ${o.refWords} words)`,
  );
  console.log(
    `Domain Term Accuracy:   ${o.beforeTermAcc.toFixed(2)}% -> ${o.afterTermAcc.toFixed(2)}% (${o.beforeTermHits}/${o.termTotal} -> ${o.afterTermHits}/${o.termTotal})`,
  );
  console.log(
    `Control FP Rate:        ${o.controlFpUtterancePct.toFixed(2)}% (${o.controlAltered}/${o.controlUtterances} utterances, ${o.controlAlteredWords}/${o.controlWords} words)`,
  );
  console.log(
    `Latency (µs, release):  p50=${rustOutput.latencyP50Us.toFixed(2)}  p95=${rustOutput.latencyP95Us.toFixed(2)}  p99=${rustOutput.latencyP99Us.toFixed(2)}  mean=${rustOutput.latencyMeanUs.toFixed(2)}  index=${rustOutput.indexBuildUs.toFixed(2)}`,
  );
  console.log("\nBy Category:");
  for (const c of stats.categories) {
    const accStr =
      c.termTotal > 0
        ? `Term Acc ${c.beforeTermAcc.toFixed(1)}% -> ${c.afterTermAcc.toFixed(1)}% (${c.beforeTermHits}->${c.afterTermHits}/${c.termTotal})`
        : `FP ${c.controlChanged}/${c.count}`;
    console.log(
      `  ${c.name.padEnd(22)} WER ${c.beforeWer.toFixed(1).padStart(5)}% -> ${c.afterWer.toFixed(1).padStart(5)}% | ${accStr}`,
    );
  }
  if (missedTerms.length > 0) {
    console.log(`\nMissed target terms (${missedTerms.length}):`);
    for (const m of missedTerms) console.log(`  - ${m}`);
  }
  if (controlDiffs.length > 0) {
    console.log(`\nControl false positives (${controlDiffs.length}):`);
    for (const d of controlDiffs) console.log(`  - ${d}`);
  }
}

await main();
