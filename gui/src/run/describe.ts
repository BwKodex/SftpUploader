// Log lines for Run events (the Upload screen's log pane).
import type { ExitCode, RunEvent } from "../ipc/bindings";
import { fmtBytes } from "../format";

export const EXIT_TEXT: Record<ExitCode, string> = {
  ok: "finished: everything delivered",
  someFailed: "finished: some files failed",
  configError: "stopped: configuration error",
  connectFailed: "stopped: connection or sign-in failed",
  lockHeld: "stopped: another Run holds the run lock",
  internal: "stopped: internal error",
  cancelled: "cancelled",
};

export const EXIT_NUMBER: Record<ExitCode, number> = {
  ok: 0,
  someFailed: 1,
  configError: 2,
  connectFailed: 3,
  lockHeld: 4,
  internal: 70,
  cancelled: 130,
};

/** One log line, or null for events too fine-grained to log. */
export function describeEvent(e: RunEvent): string | null {
  const where = (source: string | null | undefined) => (source ? `${source}: ` : "");
  switch (e.kind) {
    case "started":
      return `Run ${e.runId} started (${e.mode.kind})`;
    case "phase":
      return e.phase === "finished" ? null : `${where(e.source)}${e.phase}`;
    case "scanned":
      return `${e.source}: found ${e.files.toLocaleString("en")} files, ${fmtBytes(e.bytes)}`;
    case "archiveBuilt":
      return `${e.source}: built Archive ${e.path} (${e.members.toLocaleString("en")} files, ${fmtBytes(e.bytes)})`;
    case "fileOutcome":
      if (e.outcome === "succeeded") return `${e.source}: uploaded ${e.path}`;
      if (e.outcome === "failed") return `${e.source}: FAILED ${e.path}${e.reason ? `: ${e.reason}` : ""}`;
      return null;
    case "toolFile":
      if (e.outcome === "succeeded") return `${e.source}: wrote ${e.name}`;
      if (e.outcome === "failed") return `${e.source}: FAILED ${e.name}${e.reason ? `: ${e.reason}` : ""}`;
      return null;
    case "hostKeyPrompt":
      return `unknown host key of ${e.host}: ${e.sha256}; waiting for your answer`;
    case "hostKeyDecided":
      return e.accepted ? "host key trusted and saved" : "host key rejected";
    case "kexNegotiated":
      return `key exchange: ${e.algorithm} (${e.postQuantum ? "post-quantum hybrid" : "classical"})`;
    case "warning":
      return `${where(e.source)}warning: ${e.message}`;
    case "sourcePlanned":
      return `${e.source}: planned ${e.files.length.toLocaleString("en")} files`;
    case "planSummary": {
      const n = e.summary.warnings.length;
      return `Plan Summary ready (${n} warning${n === 1 ? "" : "s"}): View plan`;
    }
    case "finished": {
      const t = e.result.totals;
      return `Run ${EXIT_TEXT[e.result.exitCode]} (exit ${EXIT_NUMBER[e.result.exitCode]}): ${t.succeeded} uploaded, ${t.skipped} skipped, ${t.failed} failed`;
    }
  }
}
