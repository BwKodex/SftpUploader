// Variant A: classic sidebar app. One screen at a time; Upload is a dashboard page.
import { useState } from "react";
import { useStore } from "./mock";
import { Badge, HelpPanel, HistoryPanel, PlanPanel, RestorePanel, RunButtons, RunLog, SettingsPanel, UploadingNowCard, fmtBytes } from "./panels";

const NAV = ["Upload", "History", "Plan Summary", "Restore", "Settings", "Help"] as const;
export function VariantA() {
  const [page, setPage] = useState<(typeof NAV)[number]>("Upload");
  const run = useStore((s) => s.run); const cfg = useStore((s) => s.config); const last = useStore((s) => s.history[0]);
  return (
    <div className="shellA"><nav>{<h1>SftpUploader</h1>}{NAV.map((n) => <a key={n} className={page === n ? "on" : ""} onClick={() => setPage(n)}>{n}{n === "Upload" && run && !run.outcome ? " ●" : ""}</a>)}
      <div className="grow" /><div className="muted small">sftp.example.org<br />🔒 PQ key exchange</div></nav>
      <main>
        {page === "Upload" && (<><h2>Upload</h2><RunButtons />
          <div className="two"><div>{run?.progress ? <UploadingNowCard p={run.progress} /> : <div className="card muted">Idle. Last run: <Badge>{last.outcome}</Badge> {last.startedAt} — {last.totals.uploaded.toLocaleString()} files, {fmtBytes(last.totals.bytes)}</div>}
            {run?.outcome && <div className="card"><b>Run finished: {run.outcome}</b>{run.plan && <button onClick={() => setPage("Plan Summary")}>View Plan Summary</button>}</div>}
            <h3>Log</h3><RunLog /></div>
            <div className="card"><b>Sources</b>{cfg.sources.map((s) => <div key={s.name} className="row"><span>{s.name}</span><Badge>{s.policy}</Badge></div>)}</div></div></>)}
        {page === "History" && <HistoryPanel />}{page === "Plan Summary" && <PlanPanel />}{page === "Restore" && <RestorePanel />}{page === "Settings" && <SettingsPanel />}{page === "Help" && <HelpPanel />}
      </main></div>);
}
