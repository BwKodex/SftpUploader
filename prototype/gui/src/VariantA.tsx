// Variant A: classic sidebar app. One screen at a time; Upload is a dashboard page.
import { useState } from "react";
import { useStore } from "./mock";
import { useEffect } from "react";
import { Badge, RulesView, POLICY_HELP, Tip, FileProgressTable, ThemeToggle, HelpPanel, HostKeyModal, HistoryPanel, PlanPanel, RestorePanel, RunButtons, RunLog, SettingsPanel, UploadingNowCard, fmtBytes } from "./panels";

const NAV = ["Upload", "History", "Restore", "Settings", "Help"] as const;
export function VariantA() {
  const [page, setPage] = useState<(typeof NAV)[number]>("Upload");
  const theme = useStore((s) => s.theme); useEffect(() => { document.documentElement.dataset.theme = theme; }, [theme]);
  const [showPlan, setShowPlan] = useState(false);
  const [rulesOpen, setRulesOpen] = useState<string | null>(null);
  const [picked, setPicked] = useState<string[] | null>(null);
  const run = useStore((s) => s.run); const cfg = useStore((s) => s.config); const last = useStore((s) => s.history[0]);
  return (
    <div className="shellA"><nav>{<h1>SftpUploader</h1>}{NAV.map((n) => <a key={n} className={page === n ? "on" : ""} onClick={() => setPage(n)}>{n}{n === "Upload" && run && !run.outcome ? " ●" : ""}</a>)}
      <div className="grow" /><ThemeToggle /><div className="muted small" style={{ marginTop: 10 }}>sftp.example.org<br />🔒 PQ key exchange</div></nav>
      <main>
        {page === "Upload" && (<><h2>Upload</h2><RunButtons sources={picked ?? cfg.sources.map((s) => s.name)} />
          <div className="two"><div>{run?.progress ? <UploadingNowCard p={run.progress} /> : <div className="card muted">Idle. Last run: <Badge>{last.outcome}</Badge> {last.startedAt} — {last.totals.uploaded.toLocaleString()} files, {fmtBytes(last.totals.bytes)}</div>}
            {run?.outcome && <div className="card"><b>Run finished: {run.outcome}</b></div>}
            <FileProgressTable />
            <div className="row"><button className={showPlan ? "on" : ""} onClick={() => setShowPlan(!showPlan)}>{showPlan ? "Hide plan" : "View plan"}</button><span className="muted">{run?.plan ? "Plan from the Dry Run that just finished" : "Latest Dry Run plan"}</span></div>
            {showPlan && <PlanPanel />}
            <h3>Log</h3><RunLog /></div>
            <div className="card"><div className="row"><b>Sources</b><div className="grow" /><a className="muted" onClick={() => setPicked(null)}>all</a><a className="muted" onClick={() => setPicked([])}>none</a></div>{cfg.sources.map((s) => { const on = (picked ?? cfg.sources.map((x) => x.name)).includes(s.name); return <div key={s.name}><div className="row"><input type="checkbox" checked={on} onChange={() => { const cur = picked ?? cfg.sources.map((x) => x.name); setPicked(on ? cur.filter((n) => n !== s.name) : [...cur, s.name]); }} /><span>{s.name}</span><Badge>{s.policy === "upload" ? "upload as-is" : "archive"}</Badge><Tip text={POLICY_HELP[s.policy]} /><div className="grow" /><a className="muted small" onClick={() => setRulesOpen(rulesOpen === s.name ? null : s.name)}>{rulesOpen === s.name ? "▾" : "▸"} rules ({s.rules.length})</a></div>{rulesOpen === s.name && <RulesView s={s} onEdit={() => setPage("Settings")} />}</div>; })}<div className="muted small">Applies to Upload now and Dry Run</div></div></div></>)}
        {page === "History" && <HistoryPanel />}{page === "Restore" && <RestorePanel />}{page === "Settings" && <SettingsPanel />}{page === "Help" && <HelpPanel />}
      </main><HostKeyModal /></div>);
}
