// Variant C: one run console (sources | live run | log); everything else is a slide-over drawer.
import { useState } from "react";
import { mock, useStore } from "./mock";
import { Badge, HelpPanel, HistoryPanel, PlanPanel, RestorePanel, RunButtons, RunLog, SettingsPanel, UploadingNowCard } from "./panels";

const DRAWERS = ["History", "Plan Summary", "Restore", "Settings", "Help"] as const;
export function VariantC() {
  const [d, setD] = useState<(typeof DRAWERS)[number] | null>(null);
  const run = useStore((s) => s.run); const cfg = useStore((s) => s.config);
  const p = run?.progress;
  return (
    <div className="shellC"><div className="top"><b>SftpUploader</b><RunButtons /><div className="grow" />{DRAWERS.map((x) => <button key={x} onClick={() => setD(x)}>{x}{x === "Plan Summary" && run?.plan ? " ●" : ""}</button>)}</div>
      <div className="three">
        <aside><h3>Sources</h3>{cfg.sources.map((s) => <div key={s.name} className={`src ${p?.source === s.name ? "live" : ""}`}><b>{s.name}</b><div className="muted small">{s.directory}</div><Badge>{s.policy}</Badge></div>)}
          <h3>Destination</h3><div className="muted small">sftp.example.org:22<br />kex: PQ hybrid ✓<br />host key: known</div></aside>
        <section>{p ? <UploadingNowCard p={p} /> : <div className="card muted">Idle. Press Upload now or Dry Run.</div>}
          {run?.outcome && <div className="card"><b>{run.outcome}</b> {run.plan && <button onClick={() => setD("Plan Summary")}>Open Plan Summary</button>}</div>}</section>
        <aside className="logcol"><h3>Log</h3><RunLog /></aside></div>
      {d && <div className="drawer"><button className="x" onClick={() => setD(null)}>✕ close</button>
        {d === "History" && <HistoryPanel />}{d === "Plan Summary" && <PlanPanel />}{d === "Restore" && <RestorePanel />}{d === "Settings" && <SettingsPanel />}{d === "Help" && <HelpPanel />}</div>}
      {!d && run && !run.outcome && <button className="floatcancel danger" onClick={() => mock.cancel()}>Cancel run</button>}</div>);
}
