// The uploading-now card while a Run goes, then how it ended.
import type { ProgressSnapshot } from "../../ipc/bindings";
import { fmtBytes, fmtCount, fmtDuration, fmtSpeed } from "../../format";
import { EXIT_NUMBER, EXIT_TEXT } from "../../run/describe";
import { useRun } from "../../run/RunContext";
import { Bar } from "../../ui/Bar";

export function RunStatus() {
  const { store } = useRun();
  if (!store) return <div className="card muted">No Run yet. Check the Sources and press Upload now or Dry Run.</div>;
  const result = store.result;
  return (
    <>
      {result ? (
        <div role="status" className={`card result ${result.exitCode === "ok" ? "good" : "bad"}`}>
          <b>Run {EXIT_TEXT[result.exitCode]}</b>{" "}
          <span className="muted">
            (exit {EXIT_NUMBER[result.exitCode]}) · {fmtCount(result.totals.succeeded)} uploaded, {fmtCount(result.totals.skipped)} skipped,{" "}
            {fmtCount(result.totals.failed)} failed
          </span>
        </div>
      ) : (
        store.progress && <UploadingNowCard p={store.progress} />
      )}
    </>
  );
}

export function UploadingNowCard({ p }: { p: ProgressSnapshot }) {
  const speed = p.totalSpeed ?? null;
  const eta = speed && speed > 0 ? (p.bytesTotal - p.bytesAcked) / speed : null;
  return (
    <section className="card" aria-label="Uploading now">
      <div className="row">
        <b>Uploading now</b>
        <span className="badge">{p.phase}</span>
        {p.source && <span className="muted">{p.source}</span>}
      </div>
      <Bar value={p.bytesAcked} max={p.bytesTotal} label="Bytes delivered" />
      <div className="row muted">
        <span>
          {fmtCount(p.filesDone)} / {fmtCount(p.filesTotal)} files
        </span>
        <span>
          {fmtBytes(p.bytesAcked)} / {fmtBytes(p.bytesTotal)}
        </span>
        <span>{fmtSpeed(speed)}</span>
        <span>ETA {fmtDuration(eta)}</span>
      </div>
      {p.active.map((a) => (
        <div key={`${a.source}/${a.path}`} className="xfer">
          <div className="row">
            <span className="mono">{a.path}</span>
            <span className="muted small">{a.source}</span>
            <span className="grow" />
            <span className="muted small">{fmtSpeed(a.speed ?? null)}</span>
          </div>
          <Bar value={a.bytesAcked} max={a.bytesTotal} label={`Progress of ${a.path}`} />
        </div>
      ))}
      {p.active.length === 0 && <div className="muted small">No transfer in flight</div>}
    </section>
  );
}
