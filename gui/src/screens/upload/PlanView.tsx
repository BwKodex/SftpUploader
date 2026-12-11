// The inline Plan Summary of the latest Dry Run (masked shapes only).
import { useEffect, useState } from "react";
import { commands } from "../../ipc/bindings";
import type { PlanSummary } from "../../ipc/bindings";
import { fmtBytes, fmtCount } from "../../format";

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
        {plan.profile && (
          <span className="muted small">
            Profile {plan.profile.name} v{plan.profile.version} · sha256 {plan.profile.sha256}
          </span>
        )}
      </div>
      {plan.warnings.map((w, i) => (
        <div key={i} className="warnrow">
          {w.message}
        </div>
      ))}
      {plan.sources.map((s) => (
        <div key={s.source}>
          <div className="row">
            <b>{s.source}</b>
            <span className="badge">{s.policy === "upload" ? "upload as-is" : "archive"}</span>
            <span className="muted small">
              {fmtCount(s.files)} files · {fmtBytes(s.bytes)}
            </span>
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
              {s.shapes.map((sh) => (
                <tr key={sh.shape}>
                  <td className="mono">{sh.shape}</td>
                  <td>
                    {sh.route} {sh.defaultRouted && <span className="badge warn">default-routed</span>}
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
