// The History screen: every Run on this Data Directory (other accounts' and
// the scheduler's too), each Run's local per-file Report, "Retry N failed",
// a cancel request for a running Run, and the Plan Summary export.
import { save } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useState } from "react";
import type { ScreenProps } from "../../app/screens";
import { commands } from "../../ipc/bindings";
import type { AppError, ExitCode, PlanSummary, RunFileRow, RunSummary } from "../../ipc/bindings";
import { fmtBytes, fmtCount } from "../../format";
import { asAppError, useRun } from "../../run/RunContext";

const OUTCOME: Record<ExitCode, string> = {
  ok: "ok",
  someFailed: "some files failed",
  configError: "configuration error",
  connectFailed: "connection failed",
  lockHeld: "run lock held",
  internal: "internal error",
  cancelled: "cancelled",
};

function outcome(run: RunSummary): { text: string; kind: string } {
  if (run.state === "running") return { text: "running", kind: "info" };
  if (run.state === "abandoned") return { text: "abandoned", kind: "warn" };
  if (!run.exitCode) return { text: "finished", kind: "" };
  return { text: OUTCOME[run.exitCode], kind: run.exitCode === "ok" ? "good" : "bad" };
}

function when(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString();
}

const canRetry = (r: RunSummary) => r.state === "finished" && (r.mode === "upload" || r.mode === "retry") && r.totals.failed > 0;

export function HistoryScreen({ navigate }: ScreenProps) {
  const run = useRun();
  const [runs, setRuns] = useState<RunSummary[] | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  // A Run ending here (or a retry) changes the list.
  const ended = run.store?.finished ? run.store.runId : null;

  const refresh = useCallback(() => {
    commands.listRuns().then(
      (list) => {
        setRuns(list);
        setError(null);
      },
      (e) => setError(asAppError(e)),
    );
  }, []);
  useEffect(refresh, [refresh, ended]);

  const retry = async (runId: string) => {
    if (await run.retry(runId)) navigate("upload");
  };

  const requestCancel = async (runId: string) => {
    try {
      const asked = await commands.requestCancel(runId);
      setNote(asked ? `Run ${runId} was asked to cancel; it stops within a few seconds.` : `Run ${runId} is not running any more.`);
      refresh();
    } catch (e) {
      setNote(asAppError(e).message);
    }
  };

  return (
    <section>
      <h2>History</h2>
      {error && (
        <div role="alert" className="alert">
          {error.message}
        </div>
      )}
      {run.error && !run.busy && (
        <div role="alert" className="alert">
          {run.error.message}
        </div>
      )}
      {note && <div className="card muted">{note}</div>}
      <PlanExport refreshKey={ended} />
      <div className="row">
        <h3 className="grow">Runs</h3>
        <button onClick={refresh}>Refresh</button>
      </div>
      {runs && runs.length === 0 && <div className="card muted">No Runs recorded yet.</div>}
      {runs && runs.length > 0 && (
        <table aria-label="Runs">
          <thead>
            <tr>
              <th>Started</th>
              <th>Mode</th>
              <th>By</th>
              <th>Outcome</th>
              <th>Uploaded</th>
              <th>Skipped</th>
              <th>Failed</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {runs.map((r) => {
              const o = outcome(r);
              return (
                <tr key={r.runId} data-run-id={r.runId} className={open === r.runId ? "sel" : undefined}>
                  <td title={r.runId}>{when(r.startedAt)}</td>
                  <td>
                    {r.mode}
                    {r.retryOf && <span className="muted small"> of {r.retryOf.slice(0, 8)}</span>}
                  </td>
                  <td>
                    {r.startedBy}
                    <span className="muted small"> on {r.machine}</span>
                  </td>
                  <td>
                    <span className={`badge ${o.kind}`}>{o.text}</span>
                  </td>
                  <td>{fmtCount(r.totals.succeeded)}</td>
                  <td>{fmtCount(r.totals.skipped)}</td>
                  <td>{fmtCount(r.totals.failed)}</td>
                  <td className="actions">
                    <button aria-pressed={open === r.runId} className={open === r.runId ? "on" : ""} onClick={() => setOpen(open === r.runId ? null : r.runId)}>
                      Report
                    </button>
                    {canRetry(r) && (
                      <button className="primary" disabled={run.busy} onClick={() => retry(r.runId)}>
                        Retry {fmtCount(r.totals.failed)} failed
                      </button>
                    )}
                    {r.state === "running" && (
                      <button className="danger" onClick={() => requestCancel(r.runId)}>
                        Request cancel
                      </button>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
      {open && <Report runId={open} running={runs?.find((r) => r.runId === open)?.state === "running"} />}
    </section>
  );
}

/** The local per-file Report of one Run: real paths, never exported. A
 * running Run's Report follows it about once a second, with the files it
 * is uploading now. */
function Report({ runId, running }: { runId: string; running: boolean }) {
  const [files, setFiles] = useState<RunFileRow[] | null>(null);
  const [now, setNow] = useState<RunFileRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [failedOnly, setFailedOnly] = useState(false);

  useEffect(() => {
    let live = true;
    setFiles(null);
    setNow([]);
    const load = () => {
      commands.listRunFiles(runId).then(
        (f) => live && setFiles(f),
        (e) => live && setError(asAppError(e).message),
      );
      if (running) {
        commands.listFileProgress(runId).then(
          (f) => live && setNow(f),
          () => live && setNow([]),
        );
      }
    };
    load();
    const timer = running ? setInterval(load, 1000) : undefined;
    return () => {
      live = false;
      if (timer) clearInterval(timer);
    };
  }, [runId, running]);

  const done = files ?? [];
  const all = [...done, ...now.filter((n) => !done.some((f) => f.source === n.source && f.path === n.path))];
  const shown = all.filter((f) => !failedOnly || f.outcome === "failed");
  return (
    <section className="card" aria-label="Run Report">
      <div className="row">
        <b>Files of Run {runId}</b>
        <label className="check">
          <input type="checkbox" checked={failedOnly} onChange={(e) => setFailedOnly(e.target.checked)} /> Failed only
        </label>
        <span className="muted small">Local Report: it never leaves this machine. Unchanged (skipped) files have no line.</span>
      </div>
      {error && <div className="bad">{error}</div>}
      {files && all.length === 0 && <div className="muted">No file lines for this Run (yet).</div>}
      {all.length > 0 && (
        <table aria-label="Report">
          <thead>
            <tr>
              <th>Source</th>
              <th>Path</th>
              <th>Outcome</th>
              <th>Sent</th>
              <th>Reason</th>
            </tr>
          </thead>
          <tbody>
            {shown.map((f) => (
              <tr key={`${f.source}\u0000${f.path}`}>
                  <td>{f.source}</td>
                  <td className="mono">{f.path}</td>
                  <td>
                    <span className={`badge ${f.outcome === "failed" ? "bad" : f.outcome === "succeeded" ? "good" : ""}`}>{f.outcome}</span>
                  </td>
                  <td>{f.bytesSent == null ? "" : fmtBytes(f.bytesSent)}</td>
                  <td className="muted">{f.reason}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

/** Saves the latest Dry Run's masked Plan Summary as JSON. */
function PlanExport({ refreshKey }: { refreshKey: string | null }) {
  const [plan, setPlan] = useState<PlanSummary | null>(null);
  const [message, setMessage] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    commands.latestPlanSummary().then(
      (p) => live && setPlan(p),
      () => live && setPlan(null),
    );
    return () => {
      live = false;
    };
  }, [refreshKey]);

  const exportPlan = async () => {
    setMessage(null);
    const path = await save({ defaultPath: "plan-summary.json", filters: [{ name: "JSON", extensions: ["json"] }] });
    if (!path) return;
    try {
      await commands.exportPlanSummary(path);
      setMessage(`Exported to ${path}`);
    } catch (e) {
      setMessage(asAppError(e).message);
    }
  };

  return (
    <section className="card" aria-label="Plan Summary export">
      <div className="row">
        <b>Plan Summary</b>
        <span className="muted small">
          {plan
            ? `Latest Dry Run: ${plan.generatedAt}, ${plan.sources.length} Source(s), ${plan.warnings.length} warning(s). Masked: safe to share.`
            : "No Dry Run yet in this session. Run a Dry Run on the Upload screen to export its plan."}
        </span>
        <span className="grow" />
        <button disabled={!plan} onClick={exportPlan}>
          Export Plan Summary
        </button>
      </div>
      {message && <div className="muted small">{message}</div>}
    </section>
  );
}
