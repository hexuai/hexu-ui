import { randomUUID } from "node:crypto";
import type { UiSubscriber } from "./actions";
import type { SurfaceResult } from "../shared/surface";

export class UiRequests {
  private pending = new Map<
    string,
    { subscriber: UiSubscriber; finish: (result: SurfaceResult) => void }
  >();

  disconnect(subscriber: UiSubscriber) {
    for (const entry of this.pending.values()) {
      if (entry.subscriber === subscriber)
        entry.finish({ ok: false, message: "hexu disconnected. Check state before retrying." });
    }
  }

  reply(id: string, result: SurfaceResult): boolean {
    const finish = this.pending.get(id)?.finish;
    if (!finish) return false;
    finish(result);
    return true;
  }

  clear() {
    for (const { finish } of this.pending.values())
      finish({ ok: false, message: "Manager stopped." });
  }

  // A command goes to one live window. It must never be replayed by polling or reconnect.
  request(
    subscribers: Set<UiSubscriber>,
    domain: string,
    payload: Record<string, unknown>,
  ): Promise<SurfaceResult> {
    const live = [...subscribers].filter((s) => s.replies && !s.signal.aborted);
    if (live.length !== 1)
      return Promise.resolve({
        ok: false,
        message: domain === "microvm"
          ? "MicroVM actions require one open hexu window connected to the local daemon with Manager reply support."
          : "Connect exactly one hexu window with Manager reply support.",
      });
    if (this.pending.size >= 32)
      return Promise.resolve({ ok: false, message: "Too many pending hexu requests." });
    const sub = live[0];
    const id = randomUUID();
    return new Promise((resolve) => {
      const failed = () =>
        finish({
          ok: false,
          message: "hexu disconnected or timed out. Check state before retrying.",
        });
      const timeoutMs = domain === "microvm" ? 660_000 : domain === "settings" || domain === "plugins" ? 95_000 : 10_000;
      const timer = setTimeout(failed, timeoutMs);
      const finish = (result: SurfaceResult) => {
        if (!this.pending.delete(id)) return;
        clearTimeout(timer);
        sub.signal.removeEventListener("abort", failed);
        resolve(result);
      };
      this.pending.set(id, { subscriber: sub, finish });
      sub.signal.addEventListener("abort", failed, { once: true });
      void Promise.resolve()
        .then(() => {
          if (sub.signal.aborted || !this.pending.has(id)) return;
          return sub.push({
            type: "action",
            action: {
              id,
              kind: "surface",
              payload: { ...payload, domain },
              createdAt: new Date().toISOString(),
            },
          });
        })
        .catch(failed);
    });
  }
}
