#!/usr/bin/env -S npx tsx
// Says the phrases of native/hexu-ui/testdata/voice-commands.json to the dictation of the Paseo
// daemon at the speed of speech and records when which text arrives. `hexu-ui --bench-voice` reads
// the result and measures the rest of the way, up to the frame that shows the action.
//
//   cd paseo && npx tsx ../scripts/voice-command-bench.mts --out DIR [--device cpu|gpu]
//       [--model ID] [--models DIR] [--release MS,MS]
//
// Loads the installed speech models itself and does not talk to a running daemon. It makes a clip
// with the Kokoro voice model unless DIR/clips has it (PCM16, 16 kHz, mono).
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const { values: options } = parseArgs({
  options: {
    out: { type: "string" },
    paseo: { type: "string", default: process.cwd() },
    models: { type: "string", default: path.join(homedir(), ".paseo/models/local-speech") },
    model: { type: "string", default: "gguf-cohere-transcribe-2.0-nano-q8" },
    device: { type: "string", default: "gpu" },
    release: { type: "string", default: "0,200" },
  },
});
if (!options.out) throw new Error("--out DIR is missing");
const out = path.resolve(options.out);

const SAMPLE_RATE = 16_000;
/** As hexu-ui sends it: two frames of 40 ms. */
const CHUNK_MS = 80;
const CHUNK_BYTES = (SAMPLE_RATE * 2 * CHUNK_MS) / 1000;
const SPEECH_RMS = 200;

const from = (file: string) =>
  import(pathToFileURL(path.join(options.paseo, "packages/server/src/server", file)).href);
const { DictationStreamManager } = await from("dictation/dictation-stream-manager.ts");
const { Pcm16MonoResampler } = await from("agent/pcm16-resampler.ts");
const { LocalSpeechWorkerClient, WorkerBackedSpeechToTextProvider } = await from(
  "speech/providers/local/worker-client.ts",
);
const { createRequire } = await import("node:module");
const pino = createRequire(path.join(options.paseo, "packages/server/package.json"))("pino");
const logger = pino({ level: "error" });

const client = new LocalSpeechWorkerClient({
  logger,
  config: {
    modelsDir: options.models,
    voiceSttModel: options.model,
    dictationSttModel: options.model,
    dictationSttDevice: options.device,
    voiceTtsModel: "kokoro-en-v0_19",
  },
});

interface Phrase {
  say: string;
  does: string | null;
}
const phrases: Phrase[] = JSON.parse(
  readFileSync(
    fileURLToPath(new URL("../testdata/voice-commands.json", import.meta.url)),
    "utf8",
  ),
);

/** The phrase as PCM16, cut where the last word ends. */
async function speak(phrase: string, index: number): Promise<Buffer> {
  const file = path.join(out, "clips", `${phrase.replace(/[^a-z0-9]+/gi, "-").toLowerCase()}.pcm`);
  if (!existsSync(file)) {
    const { stream, format } = await client.synthesizeSpeech(phrase);
    const parts: Buffer[] = [];
    for await (const part of stream) parts.push(part);
    const rate = Number(/rate=(\d+)/.exec(format)?.[1]);
    if (!rate) throw new Error(`unknown speech format ${format}`);
    const audio = new Pcm16MonoResampler({ inputRate: rate, outputRate: SAMPLE_RATE });
    writeFileSync(file, audio.processChunk(Buffer.concat(parts)));
  }
  const pcm = readFileSync(file);
  const window = SAMPLE_RATE / 100;
  let end = 0;
  for (let at = 0; at + window * 2 <= pcm.length; at += window * 2) {
    let energy = 0;
    for (let i = 0; i < window; i += 1) energy += pcm.readInt16LE(at + i * 2) ** 2;
    if (Math.sqrt(energy / window) >= SPEECH_RMS) end = at + window * 2;
  }
  if (end === 0) throw new Error(`clip ${index} is silent: ${phrase}`);
  return pcm.subarray(0, end);
}

/** A quiet room, repeatable. */
function roomNoise(bytes: number): Buffer {
  const noise = Buffer.alloc(bytes);
  let seed = 1;
  for (let at = 0; at + 1 < bytes; at += 2) {
    seed = (seed * 48_271) % 2_147_483_647;
    noise.writeInt16LE((seed % 17) - 8, at);
  }
  return noise;
}

const until = (time: number) =>
  new Promise((resolve) => setTimeout(resolve, Math.max(0, time - performance.now())));

/** Times are milliseconds after the last word ended. */
interface Timeline extends Phrase {
  speechMs: number;
  releaseMs: number;
  partials: { ms: number; text: string }[];
  final: { ms: number; text: string };
}

async function dictate(phrase: Phrase, speech: Buffer, releaseMs: number): Promise<Timeline> {
  const speechMs = speech.length / 2 / (SAMPLE_RATE / 1000);
  const audio = Buffer.concat([speech, roomNoise(releaseMs * (SAMPLE_RATE / 1000) * 2)]);
  const partials: Timeline["partials"] = [];
  let ended = Number.NaN;
  let settle!: { resolve: (final: Timeline["final"]) => void; reject: (error: Error) => void };
  const final = new Promise<Timeline["final"]>((resolve, reject) => {
    settle = { resolve, reject };
  });
  const manager = new DictationStreamManager({
    logger,
    sessionId: "bench",
    stt: new WorkerBackedSpeechToTextProvider(client, "dictationStt"),
    emit: (message: { type: string; payload: { text?: string; error?: string } }) => {
      const ms = performance.now() - ended;
      const text = message.payload.text ?? "";
      if (message.type === "dictation_stream_partial") partials.push({ ms, text });
      if (message.type === "dictation_stream_final") settle.resolve({ ms, text });
      if (message.type === "dictation_stream_error") {
        settle.reject(new Error(message.payload.error));
      }
    },
  });
  await manager.handleStart("bench", `audio/pcm;rate=${SAMPLE_RATE};bits=16`);
  const started = performance.now();
  ended = started + speechMs;
  let seq = 0;
  for (let at = 0; at < audio.length; at += CHUNK_BYTES) {
    const chunk = audio.subarray(at, at + CHUNK_BYTES);
    // The microphone has a chunk when its last sample was heard.
    await until(started + (at + chunk.length) / 2 / (SAMPLE_RATE / 1000));
    void manager.handleChunk({
      dictationId: "bench",
      seq,
      audioBase64: chunk.toString("base64"),
      format: `audio/pcm;rate=${SAMPLE_RATE};bits=16`,
    });
    seq += 1;
  }
  await manager.handleFinish("bench", seq - 1);
  const result = { ...phrase, speechMs, releaseMs, partials, final: await final };
  manager.cleanupAll();
  return result;
}

mkdirSync(path.join(out, "clips"), { recursive: true });
const clips: Buffer[] = [];
for (const [index, phrase] of phrases.entries()) clips.push(await speak(phrase.say, index));

const timelines: Timeline[] = [];
// The first one loads the model.
await dictate(phrases[0], clips[0], 0);
for (const releaseMs of options.release.split(",").map(Number)) {
  for (const [index, phrase] of phrases.entries()) {
    const timeline = await dictate(phrase, clips[index], releaseMs);
    timelines.push(timeline);
    const first = timeline.partials[0];
    console.log(
      `${releaseMs} ms  first ${first ? Math.round(first.ms + timeline.speechMs) : "-"} ms  final +${(timeline.final.ms - releaseMs).toFixed(1)} ms  ${timeline.final.text}`,
    );
  }
}
const file = path.join(out, `${options.model}-${options.device}.json`);
writeFileSync(file, JSON.stringify({ model: options.model, device: options.device, timelines }, null, 1));
console.log(file);
client.shutdown();
process.exit(0);
