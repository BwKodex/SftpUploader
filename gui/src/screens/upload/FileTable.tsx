// The per-file progress table: one row per Source, expandable to its files
// and Archives; failed-only filter; expand and collapse all.
import { Fragment, useState } from "react";
import type { FileOutcome } from "../../ipc/bindings";
import { fmtBytes, fmtCount } from "../../format";
import { useRun } from "../../run/RunContext";
import { isFinal } from "../../run/runStore";
import type { FileRow, SourceGroup } from "../../run/runStore";
import { Bar } from "../../ui/Bar";

/** Rows shown per expanded Source; the rest are counted. */
export const MAX_ROWS = 500;

const KIND: Record<FileOutcome, string> = {
  pending: "",
  hashing: "",
  uploading: "info",
  verifying: "info",
  succeeded: "good",
  failed: "bad",
  skipped: "",
  ignored: "",
};

export function FileTable() {
  const { store } = useRun();
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [failedOnly, setFailedOnly] = useState(false);
  if (!store) return null;
  const groups = store.groups.filter((g) => g.rows.length > 0 || g.scanned);
  if (groups.length === 0) return <div className="card muted">Files appear here as the Run reaches them.</div>;

  const toggle = (name: string) => {
    const next = new Set(open);
    if (next.has(name)) next.delete(name);
    else next.add(name);
    setOpen(next);
  };
  const active = new Map((store.progress?.active ?? []).map((a) => [`${a.source}\u0000${a.path}`, a]));

  return (
    <div className="card">
      <div className="row">
        <b>Files</b>
        <label className="check">
          <input type="checkbox" checked={failedOnly} onChange={(e) => setFailedOnly(e.target.checked)} /> Failed only
        </label>
        <span className="grow" />
        <button onClick={() => setOpen(new Set(groups.map((g) => g.name)))}>Expand all</button>
        <button onClick={() => setOpen(new Set())}>Collapse all</button>
      </div>
      <table aria-label="Files">
        <tbody>
          {groups.map((g) => {
            const isOpen = open.has(g.name);
            const rows = failedOnly ? g.rows.filter((r) => r.outcome === "failed") : g.rows;
            return (
              <Fragment key={g.name}>
                <GroupRow group={g} isOpen={isOpen} onToggle={() => toggle(g.name)} />
                {isOpen &&
                  rows.slice(0, MAX_ROWS).map((r) => (
                    <FileLine key={r.path} row={r} transfer={active.get(`${r.source}\u0000${r.path}`)} />
                  ))}
                {isOpen && rows.length > MAX_ROWS && (
                  <tr>
                    <td colSpan={4} className="muted indent">
                      {fmtCount(rows.length - MAX_ROWS)} more not shown{failedOnly ? "" : "; use Failed only to find failures"}
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function GroupRow({ group, isOpen, onToggle }: { group: SourceGroup; isOpen: boolean; onToggle(): void }) {
  const done = Object.entries(group.counts)
    .filter(([o]) => isFinal(o as FileOutcome))
    .reduce((n, [, c]) => n + c, 0);
  const total = Math.max(group.scanned?.files ?? 0, group.rows.length);
  const failed = group.counts.failed;
  return (
    <tr className="grp">
      <td>
        <button className="link" aria-expanded={isOpen} onClick={onToggle}>
          {isOpen ? "▾" : "▸"} <b>{group.name}</b>
        </button>
      </td>
      <td>
        {fmtCount(done)} / {fmtCount(total)} files
      </td>
      <td className="barcell">
        <Bar value={done} max={total} label={`Progress of ${group.name}`} />
      </td>
      <td>{failed > 0 && <span className="badge bad">{fmtCount(failed)} failed</span>}</td>
    </tr>
  );
}

function FileLine({ row, transfer }: { row: FileRow; transfer?: { bytesAcked: number; bytesTotal: number } }) {
  return (
    <tr>
      <td className="mono indent">
        {row.path}
        {row.archive && (
          <span className="badge">
            Archive, {fmtCount(row.archive.members)} files
          </span>
        )}
      </td>
      <td>
        <span className={`badge ${KIND[row.outcome]}`}>{row.outcome}</span>
      </td>
      <td className="barcell">
        {transfer ? (
          <Bar value={transfer.bytesAcked} max={transfer.bytesTotal} label={`Progress of ${row.path}`} />
        ) : (
          row.archive && <span className="muted small">{fmtBytes(row.archive.bytes)}</span>
        )}
      </td>
      <td className="muted">{row.reason}</td>
    </tr>
  );
}
