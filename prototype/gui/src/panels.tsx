// PROTOTYPE shared content panels (the secondary screens). Variants decide WHERE they appear (page, tab, drawer).
import { useState } from "react";
import { mock, useStore, plan as lastPlan } from "./mock";
import type * as C from "./contract";

export const fmtBytes = (n: number) => (n >= 1024 ** 3 ? (n / 1024 ** 3).toFixed(1) + " GiB" : n >= 1024 ** 2 ? (n / 1024 ** 2).toFixed(1) + " MiB" : (n / 1024).toFixed(0) + " KiB");
export const fmtEta = (s: number | null) => (s == null ? "—" : s >= 3600 ? `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m` : `${Math.floor(s / 60)}m ${s % 60}s`);
export const Bar = ({ v, max }: { v: number; max: number }) => <div className="bar"><div style={{ width: `${max ? Math.min(100, (v / max) * 100) : 0}%` }} /></div>;
export const Badge = ({ kind, children }: { kind?: string; children: React.ReactNode }) => <span className={`badge ${kind ?? ""}`}>{children}</span>;
const outcomeKind = (o: string) => (o === "ok" ? "good" : o === "someFailed" || o === "abandoned" ? "warn" : "bad");

/** The "uploading now" card: current concurrent transfers + totals. */
export function UploadingNowCard({ p }: { p: C.ProgressSnapshot }) {
  return (
    <div className="card">
      <div className="row"><b>Uploading now</b><Badge>{p.phase}</Badge><span className="muted">{p.source}</span></div>
      <Bar v={p.bytesDone} max={p.bytesTotal} />
      <div className="row muted"><span>{p.filesDone.toLocaleString()} / {p.filesTotal.toLocaleString()} files</span><span>{fmtBytes(p.bytesDone)} / {fmtBytes(p.bytesTotal)}</span>
        <span>{fmtBytes(p.bytesPerSec)}/s</span><span>ETA {fmtEta(p.etaSec)}</span>{p.failed > 0 && <Badge kind="bad">{p.failed} failed</Badge>}</div>
      {p.active.map((a) => (
        <div key={a.name} className="xfer"><span className="mono">{a.name}</span>{a.inArchive && <span className="muted"> in {a.inArchive}</span>}<Bar v={a.bytesDone} max={a.bytesTotal} /></div>))}
      {p.active.length === 0 && <div className="muted">No transfer in flight</div>}
    </div>
  );
}

export function RunButtons() {
  const run = useStore((s) => s.run);
  const busy = !!run && !run.outcome;
  return (
    <div className="row">
      <button disabled={busy} className="primary" onClick={() => mock.start({ mode: "upload", sources: "all" })}>Upload now</button>
      <button disabled={busy} onClick={() => mock.start({ mode: "dryRun", sources: "all" })}>Dry Run</button>
      {busy && <button className="danger" onClick={() => mock.cancel()}>Cancel</button>}
      {run?.outcome && <button onClick={() => mock.dismiss()}>Dismiss</button>}
    </div>
  );
}

export function RunLog() {
  const run = useStore((s) => s.run);
  return <pre className="log">{(run?.log ?? ["No active run."]).join("\n")}</pre>;
}

export function HistoryPanel() {
  const hist = useStore((s) => s.history);
  const [open, setOpen] = useState<string | null>("r-0411");
  const [filter, setFilter] = useState<string>("all");
  return (
    <div>
      <h2>History</h2>
      <table><thead><tr><th>Started</th><th>Mode</th><th>By</th><th>Outcome</th><th>Uploaded</th><th>Failed</th><th>Size</th></tr></thead>
        <tbody>{hist.map((r) => (
          <tr key={r.runId} className={open === r.runId ? "sel" : ""} onClick={() => setOpen(open === r.runId ? null : r.runId)}>
            <td>{r.startedAt}</td><td>{r.mode}</td><td>{r.trigger}</td><td><Badge kind={outcomeKind(r.outcome)}>{r.outcome}</Badge></td>
            <td>{r.totals.uploaded.toLocaleString()}</td><td>{r.totals.failed}</td><td>{fmtBytes(r.totals.bytes)}</td></tr>))}</tbody></table>
      {open && (<div className="card"><div className="row"><b>Files in {open}</b>
        {["all", "failed", "tooRecent", "uploaded"].map((f) => <button key={f} className={filter === f ? "on" : ""} onClick={() => setFilter(f)}>{f}</button>)}
        <span className="muted">(local Report — never leaves this machine)</span></div>
        <table><tbody>{mock.files(open).filter((f) => filter === "all" || f.status === filter).map((f) => (
          <tr key={f.path}><td>{f.source}</td><td className="mono">{f.path}</td><td><Badge kind={f.status === "failed" ? "bad" : f.status === "tooRecent" ? "warn" : "good"}>{f.status}</Badge></td><td>{fmtBytes(f.bytes)}</td><td className="muted">{f.error}</td></tr>))}</tbody></table></div>)}
    </div>
  );
}

export function PlanPanel() {
  const plan = useStore((s) => s.run?.plan) ?? mockLastPlan();
  return (
    <div>
      <h2>Plan Summary <Badge>masked · exportable</Badge></h2>
      <div className="row"><button onClick={() => alert("export_plan_summary(runId, path) → plan-summary.json")}>Export Plan Summary…</button>
        <span className="muted">Profile {plan.profile?.name} v{plan.profile?.version} · sha256 {plan.profile?.sha256}</span></div>
      {plan.warnings.map((w, i) => <div key={i} className="warnrow">⚠ {w.message}</div>)}
      {plan.sources.map((s) => (<div className="card" key={s.source}><div className="row"><b>{s.source}</b><Badge>{s.policy}</Badge><span className="muted">{s.files.toLocaleString()} files · {fmtBytes(s.bytes)}</span></div>
        <table><thead><tr><th>Shape</th><th>Route</th><th>Files</th><th>Size</th></tr></thead><tbody>{s.shapes.map((sh) => (
          <tr key={sh.shape}><td className="mono">{sh.shape}</td><td>{sh.route}{sh.defaultRouted && <Badge kind="warn">default-routed</Badge>}</td><td>{sh.files.toLocaleString()}</td><td>{fmtBytes(sh.bytes)}</td></tr>))}</tbody></table></div>))}
    </div>
  );
}
const mockLastPlan = () => lastPlan;

export function SettingsPanel() {
  const cfg = useStore((s) => s.config); const secrets = useStore((s) => s.secrets); const problems = useStore((s) => s.problems);
  const [secretEdit, setSecretEdit] = useState<string | null>(null);
  return (
    <div>
      <h2>Settings</h2>
      <div className="note">Machine Config <span className="mono">{cfg.machineConfigPath}</span> is <b>{cfg.machineConfigWritable ? "writable" : "read-only for this account"}</b>. Overrides saved to <span className="mono">{cfg.userOverridesPath}</span>.</div>
      <h3>Destination <Badge>Machine Config</Badge></h3>
      <div className="grid">{cfg.destination.map((d) => <Setting key={d.key} s={d} />)}</div>
      <h3>Sources <Badge>Machine Config</Badge></h3>
      <table><tbody>{cfg.sources.map((s) => (<tr key={s.name}><td><b>{s.name}</b></td><td className="mono">{s.directory}</td><td className="mono">→ {s.remotePath}</td><td><Badge>{s.policy}</Badge></td><td className="muted">{s.profile ?? "no profile"}</td><td>🔒</td></tr>))}</tbody></table>
      <h3>Your settings</h3>
      <div className="grid">{cfg.settings.map((s) => <Setting key={s.key} s={s} editable />)}</div>
      <h3>Secrets <Badge>names only — values never shown</Badge></h3>
      {secrets.map((s) => (<div className="row" key={s.name}><span className="mono">{s.name}</span><Badge kind={s.set ? "good" : "warn"}>{s.set ? "set" : "not set"}</Badge>
        {secretEdit === s.name ? <><input type="password" placeholder="new value" autoFocus /><button onClick={() => { mock.setSecret(s.name, true); setSecretEdit(null); }}>Save</button></> : <button onClick={() => setSecretEdit(s.name)}>Set…</button>}
        {s.set && <button onClick={() => mock.setSecret(s.name, false)}>Clear</button>}</div>))}
      <h3>Validation</h3>
      {problems.map((p, i) => <div key={i} className={p.severity === "error" ? "bad" : "warnrow"}>{p.severity}: <span className="mono">{p.keyPath}</span> — {p.message}{p.suggestion && <span className="muted"> ({p.suggestion})</span>}</div>)}
      <div className="row"><button>Validate</button><button>Test connection</button><span className="muted">kex preference: prefer post-quantum, warn if classical</span></div>
    </div>
  );
}
function Setting({ s, editable }: { s: C.SettingView; editable?: boolean }) {
  return (<><label className="mono">{s.key}</label>
    <span>{editable && !s.locked ? <input value={String(s.value)} onChange={(e) => mock.setSetting(s.key, e.target.value)} /> : <input value={String(s.value)} disabled />}</span>
    <span className="muted">{s.locked ? `🔒 ${s.lockedReason}` : s.layer}</span></>);
}

export function RestorePanel() {
  const [dry, setDry] = useState(true); const [res, setRes] = useState<string | null>(null);
  return (
    <div>
      <h2>Restore from Archives</h2>
      <div className="note">Local only: reads Archives from a folder you pick, verifies SHA-256 against the Manifest, never overwrites a different file.</div>
      <div className="grid"><label>From</label><input defaultValue="/Volumes/backup/2026-12-10" /><span /><label>To</label><input defaultValue="/data/restored" /><span /></div>
      <label className="row"><input type="checkbox" checked={dry} onChange={(e) => setDry(e.target.checked)} /> Dry run (verify only)</label>
      <button className="primary" onClick={() => setRes(dry ? "Dry run: 18,432 files verified, 0 would overwrite a different file." : "Restored 18,432 files; 0 skipped as different.")}>Run restore</button>
      {res && <div className="card">{res}</div>}
    </div>
  );
}

export function HelpPanel() {
  return (
    <div>
      <h2>Help</h2>
      <ul><li><b>Upload now</b> runs all Sources; a Dry Run changes nothing and produces a Plan Summary.</li>
        <li><b>🔒 locked</b> settings come from environment, flags, or a read-only Machine Config.</li>
        <li><b>Scheduling:</b> use your OS scheduler with <span className="mono">sftpuploader --headless</span>; a run already in progress makes the second exit 4.</li>
        <li><b>First launch on macOS:</b> System Settings → Privacy &amp; Security → “Open Anyway”.</li>
        <li><b>Data Directory:</b> <span className="mono">/var/lib/sftpuploader</span> · log: <span className="mono">…/logs/sftpuploader.log</span> · v0.0.0-prototype</li></ul>
    </div>
  );
}
