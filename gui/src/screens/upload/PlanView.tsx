// The inline Plan Summary of the latest Dry Run (masked shapes only).
import { useEffect, useState } from "react";
import { commands } from "../../ipc/bindings";
import type { PlanSummary, PlanWarning } from "../../ipc/bindings";
import { fmtBytes, fmtCount } from "../../format";

/** One line per warning, as the CLI prints them. */
function describe(w: PlanWarning): string {
  switch (w.kind) {
    case "largeFiles":
      return `${w.source}: ${fmtCount(w.files)} file(s) above ${w.thresholdMib} MiB planned into Archives (largest ${fmtBytes(w.largestBytes)})`;
    case "nameCollision":
      return `${w.source}: ${fmtCount(w.archives)} Archives would collide as ${w.shape}`;
  }
}

/** `refreshKey` changes when a Run ends, so a new Dry Run's plan shows. */
export function PlanView({ refreshKey }: { refreshKey: string | null }) {
  const [plan, setPlan] = useState<PlanSummary | null | undefined>(undefined);
  useEffect(() => {
    let live = true;
    commands.latestPlanSummary().then(
      (p) => live && setPlan(p),
      () => live && setPlan(null),
    );
    return () => {
      live = false;
    };
  }, [refreshKey]);

  if (plan === undefined) return <div className="card muted">Loading the plan…</div>;
  if (plan === null) return <div className="card muted">No Dry Run yet. Run a Dry Run to see what an upload would do.</div>;
  return (
    <section className="card" aria-label="Plan Summary">
      <div className="row">
        <b>Plan Summary</b>
        <span className="badge">masked</span>
        <span className="muted small">version {plan.summaryVersion}</span>
      </div>
      {plan.warnings.map((w, i) => (
        <div key={i} className="warnrow">
          {describe(w)}
        </div>
      ))}
      {plan.sources.map((s) => (
        <div key={s.source}>
          <div className="row">
            <b>{s.source}</b>
            <span className="badge">{s.policy === "upload" ? "upload as-is" : "archive"}</span>
            <span className="muted small">
              {fmtCount(s.files)} files · {fmtBytes(s.bytes)} · {fmtCount(s.kept.files)} kept · {fmtCount(s.ignored.files)}{" "}
              ignored
            </span>
            {s.profile && (
              <span className="muted small">
                Profile {s.profile.name} v{s.profile.version} · sha256 {s.profile.sha256.slice(0, 12)}
              </span>
            )}
          </div>
          <table aria-label={`Plan of ${s.source}`}>
            <thead>
              <tr>
                <th>Shape</th>
                <th>Route</th>
                <th>Files</th>
                <th>Size</th>
              </tr>
            </thead>
            <tbody>
              {s.archiveSets.map((a) => (
                <tr key={`${a.rule ?? ""}\u0000${a.shape}`}>
                  <td className="mono">{a.shape}</td>
                  <td>
                    {fmtCount(a.archives)} Archive{a.archives === 1 ? "" : "s"}
                    {a.rule ? ` (rule ${a.rule})` : " (policy)"}
                  </td>
                  <td>{fmtCount(a.files)}</td>
                  <td>{fmtBytes(a.bytes)}</td>
                </tr>
              ))}
              {s.defaultRouted.shapes.map((sh) => (
                <tr key={`default\u0000${sh.shape}`}>
                  <td className="mono">{sh.shape}</td>
                  <td>
                    {s.defaultRouted.routedTo === "asIs" ? "as-is" : "archive"}{" "}
                    <span className="badge warn">default-routed</span>
                  </td>
                  <td>{fmtCount(sh.files)}</td>
                  <td>{fmtBytes(sh.bytes)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ))}
    </section>
  );
}
