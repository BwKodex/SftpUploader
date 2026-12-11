// The Restore screen (local only): rebuilds a Source's files from objects
// downloaded from the server plus their Manifest, checking every SHA-256.
// The dry run (verify only) is the default; nothing is ever overwritten.
import { Channel } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { useState } from "react";
import type { ScreenProps } from "../../app/screens";
import { commands } from "../../ipc/bindings";
import type { RestoreEvent, RestoreItem, RestoreReport } from "../../ipc/bindings";
import { fmtCount } from "../../format";
import { asAppError } from "../../run/RunContext";

type Manifest = Extract<RestoreEvent, { kind: "manifestChosen" }>;

const MAX_FAILURES_SHOWN = 500;

export function RestoreScreen(_props: ScreenProps) {
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [dryRun, setDryRun] = useState(true);
  const [busy, setBusy] = useState(false);
  const [manifest, setManifest] = useState<Manifest | null>(null);
  const [failures, setFailures] = useState<RestoreItem[]>([]);
  const [report, setReport] = useState<RestoreReport | null>(null);
  const [error, setError] = useState<string | null>(null);

  const browse = async (set: (path: string) => void) => {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked === "string") set(picked);
  };

  const start = async () => {
    setBusy(true);
    setManifest(null);
    setReport(null);
    setError(null);
    const failed: RestoreItem[] = [];
    const events = new Channel<RestoreEvent>((e) => {
      if (e.kind === "manifestChosen") setManifest(e);
      else if (e.status === "failed" && failed.length < MAX_FAILURES_SHOWN) failed.push(e);
    });
    try {
      const result = await commands.restore({ from, to, dryRun }, events);
      setFailures([...failed]);
      setReport(result);
      if (result.error) setError(result.error);
    } catch (e) {
      setError(asAppError(e).message);
    } finally {
      setBusy(false);
    }
  };

  const ready = from.trim() !== "" && to.trim() !== "" && !busy;
  return (
    <section>
      <h2>Restore</h2>
      <div className="card muted">
        Local only: reads the objects you downloaded from the server and their Manifest from a folder, checks every file
        against its SHA-256 and writes the Source&apos;s files into another folder. An existing different file is never
        overwritten.
      </div>
      <div className="form">
        <FolderField label="From" hint="The downloaded objects and the Manifest" value={from} onChange={setFrom} onBrowse={() => browse(setFrom)} />
        <FolderField label="To" hint="Where the files go (created if missing)" value={to} onChange={setTo} onBrowse={() => browse(setTo)} />
      </div>
      <div className="row">
        <label className="check">
          <input type="checkbox" checked={dryRun} onChange={(e) => setDryRun(e.target.checked)} /> Dry run (verify only, write nothing)
        </label>
        <button className="primary" disabled={!ready} onClick={start}>
          {dryRun ? "Verify" : "Restore files"}
        </button>
        {busy && <span className="muted">Working…</span>}
      </div>
      {error && (
        <div role="alert" className="alert">
          {error}
        </div>
      )}
      {manifest && (
        <div className="card">
          Following <span className="mono">{manifest.manifest}</span> of Source <b>{manifest.source}</b>, generated {manifest.generatedAt}.
          {!manifest.complete && (
            <div className="warnrow">This Manifest is incomplete: files that failed or were held back in that Run are not on the server and cannot be restored.</div>
          )}
        </div>
      )}
      {report && !report.error && <Result report={report} />}
      {failures.length > 0 && (
        <table aria-label="Failed files">
          <thead>
            <tr>
              <th>Path</th>
              <th>Archive</th>
              <th>Reason</th>
            </tr>
          </thead>
          <tbody>
            {failures.map((f) => (
              <tr key={`${f.archive ?? ""}\u0000${f.path}`}>
                <td className="mono">{f.path}</td>
                <td className="mono">{f.archive}</td>
                <td className="muted">{f.reason}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

function Result({ report }: { report: RestoreReport }) {
  const parts = [
    report.restored > 0 || report.verified === 0 ? `${fmtCount(report.restored)} restored` : null,
    report.verified > 0 ? `${fmtCount(report.verified)} verified` : null,
    `${fmtCount(report.alreadyPresent)} already present`,
    `${fmtCount(report.failed)} failed`,
  ].filter((p) => p !== null);
  return (
    <div role="status" className={`card result ${report.exitCode === "ok" ? "good" : "bad"}`}>
      <b>{report.exitCode === "ok" ? "Done" : "Done with failures"}</b> <span className="muted">{parts.join(", ")}</span>
    </div>
  );
}

function FolderField(props: { label: string; hint: string; value: string; onChange(v: string): void; onBrowse(): void }) {
  const id = `folder-${props.label.toLowerCase()}`;
  return (
    <div className="row">
      <label htmlFor={id} className="fieldlabel">
        {props.label}
      </label>
      <input id={id} className="grow mono" value={props.value} placeholder={props.hint} onChange={(e) => props.onChange(e.target.value)} />
      <button aria-label={`Browse for ${props.label}`} onClick={props.onBrowse}>
        Browse…
      </button>
    </div>
  );
}
