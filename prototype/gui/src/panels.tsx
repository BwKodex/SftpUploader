// PROTOTYPE shared content panels (the secondary screens). Variants decide WHERE they appear (page, tab, drawer).
import { useState } from "react";
import { mock, useStore, getStore, plan as lastPlan, fileRows } from "./mock";
import type * as C from "./contract";

export const fmtBytes = (n: number) => (n >= 1024 ** 3 ? (n / 1024 ** 3).toFixed(1) + " GiB" : n >= 1024 ** 2 ? (n / 1024 ** 2).toFixed(1) + " MiB" : (n / 1024).toFixed(0) + " KiB");
export const fmtEta = (s: number | null) => (s == null ? "—" : s >= 3600 ? `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m` : `${Math.floor(s / 60)}m ${s % 60}s`);
export const Bar = ({ v, max }: { v: number; max: number }) => <div className="bar"><div style={{ width: `${max ? Math.min(100, (v / max) * 100) : 0}%` }} /></div>;
export const POLICY_HELP = {
  upload: "Upload as-is (default): each file is uploaded individually under its own name, exactly as it is on disk. Only files matched by an Archive Rule are packed into zip Archives; Ignore Rules skip files.",
  archive: "Archive: every file that no rule keeps or ignores is packed into zip Archives, one per group (and run), with the same relative paths inside. Keep Rules let chosen files (and their index companions) still go up as-is; Ignore Rules skip files. Archives are deterministic, so unchanged content is never re-uploaded.",
};
export const Tip = ({ text }: { text: string }) => <span className="tip" tabIndex={0}>ⓘ<span className="tipbox">{text}</span></span>;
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

export function FileProgressTable() {
  const run = useStore((s) => s.run); const [open, setOpen] = useState<Record<string, boolean>>({}); const [onlyFailed, setOnlyFailed] = useState(false);
  if (!run?.progress) return <div className="card muted">Per-file progress appears here while a run is active.</div>;
  const rows = fileRows(run.progress, !!run.outcome).filter((r) => !onlyFailed || r.status === "failed");
  const groups = new Map<string, C.FileProgress[]>();
  rows.forEach((r) => { const k = `${r.source} · ${r.archive ?? "(uploaded as-is)"}`; groups.set(k, [...(groups.get(k) ?? []), r]); });
  const kind = (s: string) => (s === "failed" ? "bad" : s === "uploaded" ? "good" : s === "uploading" ? "" : s === "queued" ? "" : "warn");
  return (
    <div className="card"><div className="row"><b>Files</b><label className="row"><input type="checkbox" checked={onlyFailed} onChange={(e) => setOnlyFailed(e.target.checked)} /> failed only</label>
      <button onClick={() => setOpen(Object.fromEntries([...groups.keys()].map((k) => [k, true])))}>Expand all</button><button onClick={() => setOpen({})}>Collapse all</button></div>
      <table><tbody>{[...groups.entries()].map(([k, fs]) => {
        const done = fs.filter((f) => f.status === "uploaded").length, bad = fs.filter((f) => f.status === "failed").length, isOpen = !!open[k];
        return (<>
          <tr key={k} className="grp" onClick={() => setOpen({ ...open, [k]: !isOpen })}><td>{isOpen ? "▾" : "▸"} <b>{k}</b></td><td>{done}/{fs.length} files</td><td style={{ width: "30%" }}><Bar v={done} max={fs.length} /></td><td>{bad > 0 && <Badge kind="bad">{bad} failed</Badge>}</td></tr>
          {isOpen && fs.map((f) => (<tr key={f.path + f.source}><td className="mono indent">{f.path}</td><td><Badge kind={kind(f.status)}>{f.status}</Badge></td><td><Bar v={f.bytesDone} max={f.bytesTotal} /></td><td className="muted">{fmtBytes(f.bytesTotal)} {f.error}</td></tr>))}</>);
      })}</tbody></table></div>);
}

export function ThemeToggle() {
  const t = useStore((s) => s.theme);
  return <button onClick={() => mock.setTheme(t === "dark" ? "light" : "dark")} title="Theme (saved as a User Override: ui.theme)">{t === "dark" ? "☾ Dark" : "☀ Light"}</button>;
}

export function RunButtons({ sources }: { sources?: string[] }) {
  const run = useStore((s) => s.run);
  const sel: C.RunRequest["sources"] = sources ?? "all"; const none = Array.isArray(sel) && sel.length === 0;
  const busy = !!run && !run.outcome;
  return (
    <div className="row">
      <button disabled={busy || none} className="primary" onClick={() => mock.start({ mode: "upload", sources: sel })}>Upload now{Array.isArray(sel) ? ` (${sel.length})` : ""}</button>
      <button disabled={busy || none} onClick={() => mock.start({ mode: "dryRun", sources: sel })}>Dry Run</button>
      {busy && <button className="danger" onClick={() => mock.cancel()}>Cancel</button>}
      {run?.outcome && <button onClick={() => mock.dismiss()}>Dismiss</button>}
    </div>
  );
}

export function HostKeyModal() {
  const hp = useStore((s) => s.run?.hostPrompt);
  if (!hp || hp.kind !== "hostKeyPrompt") return null;
  return (<div className="modalbg"><div className="modal"><h2>Unknown server host key</h2>
    <p>This is the first connection to <b>sftp.example.org</b>. Verify the fingerprint with the server administrator before trusting it.</p>
    <div className="mono">{hp.fingerprintSha256}<br />{hp.fingerprintMd5}</div>
    <div className="row"><button className="primary" onClick={() => mock.answerHostKey(true)}>Trust and continue</button><button onClick={() => mock.answerHostKey(false)}>Reject</button></div></div></div>);
}

export function RunLog() {
  const run = useStore((s) => s.run);
  return <pre className="log">{(run?.log ?? ["No active run."]).join("\n")}</pre>;
}

export function HistoryPanel() {
  const hist = useStore((s) => s.history); const busy = useStore((s) => !!s.run && !s.run.outcome);
  const [open, setOpen] = useState<string | null>("r-0411");
  const [filter, setFilter] = useState<string>("all");
  return (
    <div>
      <h2>History</h2>
      <table><thead><tr><th>Started</th><th>Mode</th><th>By</th><th>Outcome</th><th>Uploaded</th><th>Failed</th><th>Size</th><th></th></tr></thead>
        <tbody>{hist.map((r) => (
          <tr key={r.runId} className={open === r.runId ? "sel" : ""} onClick={() => setOpen(open === r.runId ? null : r.runId)}>
            <td>{r.startedAt}</td><td>{r.mode}</td><td>{r.trigger}</td><td><Badge kind={outcomeKind(r.outcome)}>{r.outcome}</Badge></td>
            <td>{r.totals.uploaded.toLocaleString()}</td><td>{r.totals.failed}</td><td>{fmtBytes(r.totals.bytes)}</td>
            <td>{r.mode === "upload" && r.totals.failed > 0 && <button className="primary" disabled={busy} onClick={(e) => { e.stopPropagation(); mock.retry(r.runId); }}>Retry {r.totals.failed} failed</button>}</td></tr>))}</tbody></table>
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

const RULE_HELP = {
  ignore: "Ignore: matching files are never uploaded or packed. Wins over Keep and Archive.",
  keep: "Keep: matching files are uploaded as-is even under the Archive policy. An optional companion (e.g. an index file) follows its data file: it is kept only if that data file was found and is itself kept.",
  archive: "Archive: matching files are packed into zip Archives (named by the rule). Under the Archive policy, files no rule matches are packed too.",
};
function RulesEditor({ s, draft, setDraft, writable, prefix, title, hideOrigin }: { s: { name: string; rules: C.Rule[]; groupPattern: string; runPattern: string }; draft: Record<string, unknown>; setDraft: (d: Record<string, unknown>) => void; writable: boolean; prefix?: string; title?: string; hideOrigin?: boolean }) {
  const key = (k: string) => `${prefix ?? `source.${s.name}`}.${k}`;
  const rules = (draft[key("rules")] as C.Rule[] | undefined) ?? s.rules;
  const set = (k: string, v: unknown) => setDraft({ ...draft, [key(k)]: v });
  const upd = (id: string, patch: Partial<C.Rule>) => set("rules", rules.map((r) => (r.id === id ? { ...r, ...patch } : r)));
  const add = (kind: C.Rule["kind"]) => set("rules", [...rules, { id: "u" + Math.random().toString(36).slice(2, 7), kind, pattern: "", origin: writable ? "machine" : "user", ...(kind === "archive" ? { name: "" } : {}) } as C.Rule]);
  const val = (k: "groupPattern" | "runPattern") => String(key(k) in draft ? draft[key(k)] : s[k]);
  const editable = (r: C.Rule) => r.origin === "user" || writable;
  const PatternCell = ({ pattern }: { pattern: string }) => { const t = pattern ? mock.testPattern(pattern) : null; return <span className="muted small">{t ? (t.ok ? `matches ~${t.matches.toLocaleString()} of 18,432 files` : <span className="bad">⚠ {t.error}</span>) : ""}</span>; };
  return (<div className="card rules"><div className="row"><b>{title ?? `Rules for ${s.name}`}</b><Tip text="Patterns are regular expressions on the Source-relative path (Rust dialect: no lookahead/lookbehind/backreferences). Precedence: Ignore, then Keep, then Archive, then the Source's policy. Your rules are added after the machine's rules." /><span className="muted">{hideOrigin ? "" : writable ? "saved to Machine Config" : "your rules are saved to your overrides; machine rules are read-only"}</span></div>
    {(["ignore", "keep", "archive"] as const).map((kind) => (<div key={kind}><h3>{kind} rules <Tip text={RULE_HELP[kind]} /></h3>
      {rules.filter((r) => r.kind === kind).map((r) => (<div className="ruleline" key={r.id}>
        <input className="mono wide" placeholder="regex, e.g. \\.tmp$" value={r.pattern} disabled={!editable(r)} onChange={(e) => upd(r.id, { pattern: e.target.value })} />
        {kind === "archive" && <input placeholder="rule name" value={r.name ?? ""} disabled={!editable(r)} onChange={(e) => upd(r.id, { name: e.target.value })} />}
        {kind === "keep" && <input className="mono" placeholder="companion of data file (optional)" value={r.companion ?? ""} disabled={!editable(r)} onChange={(e) => upd(r.id, { companion: e.target.value })} />}
        {!hideOrigin && <Badge kind={r.origin === "user" ? "warn" : undefined}>{r.origin === "user" ? "yours" : "machine"}</Badge>}
        {(r.origin === "user" || hideOrigin) && <button onClick={() => set("rules", rules.filter((x) => x.id !== r.id))}>Remove</button>}<PatternCell pattern={r.pattern} /></div>))}
      <button onClick={() => add(kind)}>+ Add {kind} rule</button></div>))}
    <h3>Grouping <Tip text="Optional. A group pattern with a named capture (?<group>…) splits files into one Archive per group; a run pattern with (?<run>…) separates runs. A file with no single group value goes to the run-level Archive." /></h3>
    <div className="grid2"><label>Group pattern</label><span><input className="mono wide" value={val("groupPattern")} placeholder="^(?<group>…)/" onChange={(e) => set("groupPattern", e.target.value)} /> <PatternCell pattern={val("groupPattern")} /></span>
      <label>Run pattern</label><span><input className="mono wide" value={val("runPattern")} placeholder="^(?<run>…)/" onChange={(e) => set("runPattern", e.target.value)} /> <PatternCell pattern={val("runPattern")} /></span></div></div>);
}

/** Read-only rules summary (Upload page). */
export function RulesView({ s, onEdit }: { s: C.SourceView; onEdit?: () => void }) {
  const prof = useStore((st) => st.profiles.find((x) => x.name === s.profile));
  const all = [...(prof?.rules.map((r) => ({ ...r, fromProfile: true })) ?? []), ...s.rules.map((r) => ({ ...r, fromProfile: false }))];
  const order = ["ignore", "keep", "archive"] as const;
  return (<div className="rulesview">
    <div className="muted small">Order of effect: Ignore → Keep → Archive → policy ({s.policy === "upload" ? "upload as-is" : "archive"}){prof ? ` · profile ${prof.name} v${prof.version}` : ""}</div>
    {all.length === 0 && <div className="muted small">No rules: {s.policy === "upload" ? "every file is uploaded as-is." : "every file is packed into Archives."}</div>}
    {order.flatMap((k) => all.filter((r) => r.kind === k).map((r) => (
      <div key={r.id} className="small"><Badge kind={k === "ignore" ? "bad" : k === "keep" ? "good" : "warn"}>{k}</Badge> <span className="mono">{r.pattern}</span>{r.name && <span className="muted"> → {r.name}</span>}{r.companion && <span className="muted"> + companion {r.companion}</span>}{r.fromProfile ? <> <Badge>profile</Badge></> : r.origin === "user" && <> <Badge kind="warn">yours</Badge></>}</div>)))}
    {s.groupPattern && <div className="small"><Badge>group</Badge> <span className="mono">{s.groupPattern}</span></div>}
    {s.runPattern && <div className="small"><Badge>run</Badge> <span className="mono">{s.runPattern}</span></div>}
    {onEdit && <a className="small" onClick={onEdit}>Edit rules in Settings →</a>}</div>);
}

function ListEditor({ label, tip, value, onChange, disabled }: { label: string; tip: string; value: string[]; onChange: (v: string[]) => void; disabled: boolean }) {
  return (<><label>{label} <Tip text={tip} /></label><textarea className="mono" rows={Math.max(2, value.length + 1)} disabled={disabled} placeholder="one regex per line" value={value.join("\n")} onChange={(e) => onChange(e.target.value.split("\n"))} /></>);
}
function ProfilesSection({ draft, setDraft, writable }: { draft: Record<string, unknown>; setDraft: (d: Record<string, unknown>) => void; writable: boolean }) {
  const profiles = useStore((s) => s.profiles); const [sel, setSel] = useState<string | null>(null);
  const p = profiles.find((x) => x.name === sel); const pre = p ? `profile.${p.name}` : ""; const canEdit = !!p && (p.origin === "user" || writable);
  const g = <T,>(k: string, dv: T): T => (p && `${pre}.${k}` in draft ? (draft[`${pre}.${k}`] as T) : dv);
  return (<div><h3>Packaging profiles <Tip text="A profile is a shared, versioned file of patterns only (rules, grouping, masking, compression, large-file threshold). Several Sources can use one profile; a Source's own rules are added after the profile's. The profile's name, version and SHA-256 are recorded in each Manifest. Profiles never contain real identifiers." /></h3>
    <table><thead><tr><th>Name</th><th>Version</th><th>File</th><th>Used by</th><th></th></tr></thead><tbody>{profiles.map((x) => (
      <tr key={x.name} className={sel === x.name ? "sel" : ""} onClick={() => setSel(sel === x.name ? null : x.name)}><td><b>{x.name}</b> <Badge kind={x.origin === "user" ? "warn" : undefined}>{x.origin === "user" ? "yours" : "machine"}</Badge></td><td>v{x.version}</td><td className="mono">{x.path}<div className="muted small">sha256 {x.sha256}</div></td><td>{x.usedBy.join(", ") || <span className="muted">unused</span>}</td>
        <td><button onClick={(e) => { e.stopPropagation(); setSel(sel === x.name ? null : x.name); }}>{sel === x.name ? "Hide" : x.origin === "user" || writable ? "Edit" : "View"}</button></td></tr>))}</tbody></table>
    <div className="row"><button onClick={() => setSel(mock.newProfile() ?? null)}>+ New profile</button><button onClick={() => alert("import_profile(path): validates schema and regex dialect, shows problems before accepting")}>Import…</button><span className="muted small">Profiles you create or import live in your own config folder.</span></div>
    {p && (<div className="card"><div className="row"><b>{p.name}</b><Badge>v{p.version} → v{p.version + 1} on save</Badge><div className="grow" />
      {!canEdit && <><span className="muted small">Read-only: machine profile and Machine Config is not writable for you.</span><button className="primary" onClick={() => setSel(mock.duplicateProfile(p.name) ?? null)}>Duplicate to edit</button></>}
      <button onClick={() => alert("export_profile(name, path) → .toml")}>Export…</button>
      {p.origin === "user" && <button className="danger" disabled={p.usedBy.length > 0} title={p.usedBy.length ? "In use by a Source" : ""} onClick={() => { mock.deleteProfile(p.name); setSel(null); }}>Delete</button>}</div>
      <RulesEditor s={{ name: p.name, rules: p.rules, groupPattern: p.groupPattern, runPattern: p.runPattern }} draft={draft} setDraft={setDraft} writable={canEdit} prefix={pre} title="Profile rules and grouping" hideOrigin />
      <div className="grid2" style={{ marginTop: 10 }}>
        <ListEditor label="Mask patterns" tip="Used only for the exportable Plan Summary: parts of a path matching these patterns are replaced by tokens so no real identifiers leave the machine." value={g("maskPatterns", p.maskPatterns)} disabled={!canEdit} onChange={(v) => setDraft({ ...draft, [`${pre}.maskPatterns`]: v })} />
        <ListEditor label="Compress patterns" tip="Files matching these patterns are stored deflate-compressed inside Archives. By default members are stored uncompressed." value={g("compressPatterns", p.compressPatterns)} disabled={!canEdit} onChange={(v) => setDraft({ ...draft, [`${pre}.compressPatterns`]: v })} />
        <label>Large-file warning (MiB) <Tip text="A Dry Run warns about files at or above this size. Default 100." /></label><input type="number" disabled={!canEdit} value={g("largeFileWarnMiB", p.largeFileWarnMiB)} onChange={(e) => setDraft({ ...draft, [`${pre}.largeFileWarnMiB`]: e.target.value })} /></div>
      <div className="muted small">Used by: {p.usedBy.join(", ") || "no Source"}. Saved with the Save button above; saving bumps the version and recomputes the SHA-256.</div></div>)}</div>);
}

export function SettingsPanel() {
  const cfg = useStore((s) => s.config); const secrets = useStore((s) => s.secrets); const problems = useStore((s) => s.problems);
  const [secretEdit, setSecretEdit] = useState<string | null>(null);
  const profilesList = useStore((s) => s.profiles);
  const [rulesFor, setRulesFor] = useState<string | null>(null);
  const [draft, setDraft] = useState<Record<string, unknown>>({}); const dirty = Object.keys(draft).length > 0;
  return (
    <div>
      <div className="row savebar"><h2 style={{ margin: 0 }}>Settings</h2><div className="grow" />{dirty && <span className="muted">{Object.keys(draft).length} unsaved change(s)</span>}
        <button disabled={!dirty} onClick={() => setDraft({})}>Discard</button><button className="primary" disabled={!dirty} onClick={() => { mock.saveSettings(draft); getStore().profiles.forEach((x) => { if (Object.keys(draft).some((k) => k.startsWith(`profile.${x.name}.`))) mock.saveProfile(x.name, draft); }); setDraft({}); }}>Save</button></div>
      <div className="note">Machine Config <span className="mono">{cfg.machineConfigPath}</span> is <b>{cfg.machineConfigWritable ? "writable" : "read-only for this account"}</b>.{!cfg.machineConfigWritable && <> Changes to Destination and Sources are saved as <b>your overrides</b> in <span className="mono">{cfg.userOverridesPath}</span>; they apply only to you and can be reverted.</>}</div>
      <h3>Destination <Badge>Machine Config · editable</Badge></h3>
      <div className="grid">{cfg.destination.map((d) => <Setting key={d.key} s={d} editable draft={draft} setDraft={setDraft} />)}</div>
      <h3>Sources <Badge>Machine Config · editable</Badge></h3>
      <table><tbody>{cfg.sources.map((s) => { const f = (k: "directory" | "remotePath") => `source.${s.name}.${k}`; return (<tr key={s.name}><td><b>{s.name}</b></td>
        <td><input className="mono" value={String(f("directory") in draft ? draft[f("directory")] : s.directory)} onChange={(e) => setDraft({ ...draft, [f("directory")]: e.target.value })} /></td>
        <td><input className="mono" value={String(f("remotePath") in draft ? draft[f("remotePath")] : s.remotePath)} onChange={(e) => setDraft({ ...draft, [f("remotePath")]: e.target.value })} /></td>
        <td><Badge>{s.policy === "upload" ? "upload as-is" : "archive"}</Badge> <Tip text={POLICY_HELP[s.policy]} /></td><td><select value={String(`source.${s.name}.profile` in draft ? draft[`source.${s.name}.profile`] : s.profile ?? "")} onChange={(e) => setDraft({ ...draft, [`source.${s.name}.profile`]: e.target.value || null })}><option value="">no profile</option>{profilesList.map((x) => <option key={x.name} value={x.name}>{x.name} v{x.version}</option>)}</select></td><td><button className={rulesFor === s.name ? "on" : ""} onClick={() => setRulesFor(rulesFor === s.name ? null : s.name)}>Rules ({(((draft[`source.${s.name}.rules`] as C.Rule[] | undefined) ?? s.rules).length)})</button></td><td>{s.origin === "user" ? <><Badge kind="warn">your source</Badge> <button onClick={() => mock.removeSource(s.name)}>Remove</button></> : s.overriddenFields.length > 0 && <Badge kind="warn">your override</Badge>}</td></tr>); })}</tbody></table>
      {cfg.sources.filter((s) => s.name === rulesFor).map((s) => <RulesEditor key={s.name} s={s} draft={draft} setDraft={setDraft} writable={cfg.machineConfigWritable} />)}
      <AddSource writable={cfg.machineConfigWritable} />
      <ProfilesSection draft={draft} setDraft={setDraft} writable={cfg.machineConfigWritable} />
      <h3>Your settings</h3>
      <div className="grid">{cfg.settings.map((s) => <Setting key={s.key} s={s} editable draft={draft} setDraft={setDraft} />)}</div>
      <h3>Secrets <Badge>names only — values never shown</Badge></h3>
      {secrets.map((s) => (<div className="row" key={s.name}><span className="mono">{s.name}</span><Badge kind={s.set ? "good" : "warn"}>{s.set ? "set" : "not set"}</Badge>
        {secretEdit === s.name ? <><input type="password" placeholder="new value" autoFocus /><button onClick={() => { mock.setSecret(s.name, true); setSecretEdit(null); }}>Save</button></> : <button onClick={() => setSecretEdit(s.name)}>Set…</button>}
        {s.set && <button onClick={() => mock.setSecret(s.name, false)}>Clear</button>}</div>))}
      <h3>Validation</h3>
      {problems.map((p, i) => <div key={i} className={p.severity === "error" ? "bad" : "warnrow"}>{p.severity}: <span className="mono">{p.keyPath}</span> — {p.message}{p.suggestion && <span className="muted"> ({p.suggestion})</span>}</div>)}
      <h3>Logs and diagnostics <Tip text="Logs are private to this machine and account; they may contain real file names. Diagnostics export is a masked bundle you can share: no file lists, Manifests, Reports or secrets, with host names, users and paths replaced by tokens. You see what is included before saving." /></h3>
      <div className="row"><button onClick={() => alert("Open log folder: ~/.local/state/sftpuploader/logs")}>Open log folder</button><button onClick={() => alert("Export diagnostics: shows the list of included parts (version, masked config, problems, last 20 Runs, masked log tail), then saves a file. Nothing is sent.")}>Export diagnostics…</button></div>
      <div className="row"><button>Validate</button><button>Test connection</button><span className="muted">kex preference: prefer post-quantum, warn if classical</span></div>
    </div>
  );
}
function AddSource({ writable }: { writable: boolean }) {
  const [f, setF] = useState({ name: "", directory: "", remotePath: "", policy: "upload" as "upload" | "archive" }); const [err, setErr] = useState("");
  return (<div className="card"><div className="row"><b>Add Source</b><span className="muted">{writable ? "saved to Machine Config (shared by all users)" : "saved to your overrides — only you will see it"}</span></div>
    <div className="row"><input placeholder="name" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} /><input placeholder="local directory" value={f.directory} onChange={(e) => setF({ ...f, directory: e.target.value })} /><input placeholder="remote path" value={f.remotePath} onChange={(e) => setF({ ...f, remotePath: e.target.value })} />
      <select value={f.policy} onChange={(e) => setF({ ...f, policy: e.target.value as "upload" | "archive" })}><option value="upload" title={POLICY_HELP.upload}>upload as-is</option><option value="archive" title={POLICY_HELP.archive}>archive</option></select><Tip text={POLICY_HELP[f.policy]} />
      <button className="primary" disabled={!f.name || !f.directory || !f.remotePath} onClick={() => { if (mock.addSource(f)) { setF({ ...f, name: "", directory: "", remotePath: "" }); setErr(""); } else setErr("A Source with that name already exists"); }}>Add</button></div>{err && <div className="bad">{err}</div>}</div>);
}
const SELECTS: Record<string, string[]> = { "logging.level": ["error", "warn", "info", "debug", "trace"], "ui.log_level": ["error", "warn", "info", "debug", "trace"], "logging.format": ["text", "json"], "logging.console": ["auto", "always", "never"] };
function Setting({ s, editable, draft, setDraft }: { s: C.SettingView; editable?: boolean; draft?: Record<string, unknown>; setDraft?: (d: Record<string, unknown>) => void }) {
  return (<><label className="mono">{s.key}</label>
    <span>{editable && !s.locked && draft && setDraft && SELECTS[s.key] ? <select value={String(s.key in draft ? draft[s.key] : s.value)} onChange={(e) => setDraft({ ...draft, [s.key]: e.target.value })}>{SELECTS[s.key].map((o) => <option key={o} value={o}>{o}</option>)}</select> : editable && !s.locked && draft && setDraft && s.key === "sftp.auth" ? <select value={String(s.key in draft ? draft[s.key] : s.value)} onChange={(e) => setDraft({ ...draft, [s.key]: e.target.value })}><option value="password">password (secret in Secret Store)</option><option value="key">private key (passphrase in Secret Store)</option></select> : editable && !s.locked && draft && setDraft ? <input value={String(s.key in draft ? draft[s.key] : s.value)} onChange={(e) => setDraft({ ...draft, [s.key]: e.target.value })} /> : <input value={String(s.value)} disabled />}</span>
    <span className="muted">{s.locked ? `🔒 ${s.lockedReason}` : s.layer === "user" && s.machineValue !== undefined ? <><Badge kind="warn">your override</Badge> machine: {String(s.machineValue)} <a onClick={() => mock.revert(s.key)}>revert</a></> : s.layer}</span></>);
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
