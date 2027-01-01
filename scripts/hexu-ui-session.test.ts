import { expect, test } from "bun:test";
import { dumpTimeoutDiagnostics } from "./hexu-ui-session.ts";

test("dumpTimeoutDiagnostics captures metadata and thread stacks for a live process", async () => {
  const child = Bun.spawn([process.execPath, "-e", "setTimeout(() => {}, 30_000)"], {
    stdout: "ignore",
    stderr: "ignore",
  });
  try {
    let output = "";
    dumpTimeoutDiagnostics(child.pid, "60.0", "hexu-ui-script: start 1/7 warm (16s)", (chunk) => {
      output += chunk;
    });
    expect(output).toContain(`[hexu-ui-session] timeout after 60.0s (pid=${child.pid}, last progress: hexu-ui-script: start 1/7 warm (16s))`);
    if (process.platform === "linux") {
      expect(output).toContain("[hexu-ui-session] exe:");
      expect(output).toContain("[hexu-ui-session] cmdline:");
      expect(output).toContain("[hexu-ui-session] status:");
      expect(output).toContain(`Pid:\t${child.pid}`);
      expect(
        output.includes("[hexu-ui-session] gdb thread apply all bt:") ||
          output.includes(`[hexu-ui-session] /proc/${child.pid}/task stacks:`),
      ).toBe(true);
    }
  } finally {
    child.kill("SIGKILL");
    await child.exited;
  }
});
