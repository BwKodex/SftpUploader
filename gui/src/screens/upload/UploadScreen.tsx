// The Upload screen: Source checkboxes, Upload now / Dry Run, the
// uploading-now card, the per-file table, the inline plan and the log.
import { useEffect, useMemo, useState } from "react";
import type { ScreenProps } from "../../app/screens";
import { commands } from "../../ipc/bindings";
import type { UploadView } from "../../ipc/bindings";
import { asAppError, useRun } from "../../run/RunContext";
import { FileTable } from "./FileTable";
import { PlanView } from "./PlanView";
import { RunLog } from "./RunLog";
import { RunStatus } from "./RunStatus";
import { SourcePicker } from "./SourcePicker";

export function UploadScreen(_props: ScreenProps) {
  const run = useRun();
  const [view, setView] = useState<UploadView | null>(null);
  const [checked, setChecked] = useState<string[] | null>(null);
  const [showPlan, setShowPlan] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  useEffect(() => {
    commands.uploadView().then(setView, (e) => setLoadError(asAppError(e).message));
  }, []);

  // Until the user changes it, the selection is every enabled Source.
  const selection = useMemo(
    () => checked ?? view?.sources.filter((s) => s.enabled).map((s) => s.name) ?? [],
    [checked, view],
  );
  // Keep the configuration's order.
  const ordered = (view?.sources ?? []).map((s) => s.name).filter((n) => selection.includes(n));
  const none = ordered.length === 0;

  return (
    <section>
      <h2>Upload</h2>
      {view && <Problems view={view} />}
      {loadError && <div className="bad">Cannot read the configuration: {loadError}</div>}
      {run.error && (
        <div role="alert" className="alert">
          {run.error.message}
          <button className="link" onClick={run.clearError} aria-label="Dismiss">
            ×
          </button>
        </div>
      )}
      <div className="row">
        <button className="primary" disabled={run.busy || none} onClick={() => run.start({ mode: "upload", sources: ordered })}>
          Upload now{none ? "" : ` (${ordered.length})`}
        </button>
        <button disabled={run.busy || none} onClick={() => run.start({ mode: "dryRun", sources: ordered })}>
          Dry Run
        </button>
        {run.busy && (
          <button className="danger" onClick={run.cancel}>
            Cancel
          </button>
        )}
        {view?.destination && <span className="muted small">to {view.destination}</span>}
      </div>
      <div className="two">
        <div className="maincol">
          <RunStatus />
          <FileTable />
          <div className="row">
            <button aria-pressed={showPlan} className={showPlan ? "on" : ""} onClick={() => setShowPlan(!showPlan)}>
              {showPlan ? "Hide plan" : "View plan"}
            </button>
            <span className="muted small">The Plan Summary of the latest Dry Run</span>
          </div>
          {showPlan && <PlanView refreshKey={run.store?.finished ? run.store.runId : null} />}
          <h3>Log</h3>
          <RunLog />
        </div>
        <SourcePicker sources={view?.sources ?? []} selected={selection} onChange={setChecked} />
      </div>
    </section>
  );
}

function Problems({ view }: { view: UploadView }) {
  if (view.dataDirReady && view.problems.length === 0) return null;
  return (
    <div className="card problems">
      {!view.dataDirReady && (
        <div className="warnrow">
          No Data Directory at <span className="mono">{view.dataDir}</span>. An administrator creates it once with{" "}
          <span className="mono">sftpuploader --init-data-dir</span>.
        </div>
      )}
      {view.problems.map((p, i) => (
        <div key={i} className={p.severity === "error" ? "bad" : "warnrow"}>
          {p.severity}: <span className="mono">{p.keyPath}</span> {p.message}
          {p.suggestion && <span className="muted"> ({p.suggestion})</span>}
        </div>
      ))}
    </div>
  );
}
