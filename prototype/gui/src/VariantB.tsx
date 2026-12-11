// Variant B: top tabs with an always-visible run strip, so progress follows you across tabs.
import { useState } from "react";
import { mock, useStore } from "./mock";
import { Bar, Badge, HelpPanel, HistoryPanel, PlanPanel, RestorePanel, RunButtons, SettingsPanel, UploadingNowCard, fmtBytes, fmtEta } from "./panels";

const TABS = ["Upload", "History", "Settings", "Restore", "Help"] as const;
export function VariantB() {
  const [tab, setTab] = useState<(typeof TABS)[number]>("Upload");
  const run = useStore((s) => s.run); const hist = useStore((s) => s.history);
  const p = run?.progress;
  return (
    <div className="shellB">
      <header><b>SftpUploader</b><div className="tabs">{TABS.map((t) => <a key={t} className={tab === t ? "on" : ""} onClick={() => setTab(t)}>{t}</a>)}</div></header>
      <div className="strip">{run ? (<><Badge>{run.mode}</Badge><span>{run.outcome ?? p?.phase ?? "starting"}</span>{p && <><div className="grow"><Bar v={p.bytesDone} max={p.bytesTotal} /></div><span>{Math.round((p.bytesDone / p.bytesTotal) * 100)}% · ETA {fmtEta(p.etaSec)}</span></>}
        {!run.outcome ? <button className="danger" onClick={() => mock.cancel()}>Cancel</button> : <button onClick={() => mock.dismiss()}>Dismiss</button>}
        {run.plan && <button onClick={() => setTab("History")}>Plan ↓</button>}</>) : <span className="muted">Idle — next scheduled run 02:00 (OS scheduler)</span>}</div>
      <main>
        {tab === "Upload" && (<><div className="hero"><RunButtons /><div className="muted">3 Sources · sftp.example.org · password in Secret Store</div></div>
          {p ? <UploadingNowCard p={p} /> : <div className="card"><b>Recent runs</b>{hist.slice(0, 4).map((r) => <div key={r.runId} className="row"><span>{r.startedAt}</span><Badge>{r.outcome}</Badge><span className="muted">{r.totals.uploaded.toLocaleString()} files · {fmtBytes(r.totals.bytes)}</span></div>)}</div>}
          {run?.plan && <PlanPanel />}</>)}
        {tab === "History" && <HistoryPanel />}{tab === "Settings" && <SettingsPanel />}{tab === "Restore" && <RestorePanel />}{tab === "Help" && <HelpPanel />}
      </main></div>);
}
