// The Sources card: a checkbox per Source (the selection applies to Upload
// now and Dry Run) and each Source's rules, read-only.
import { useState } from "react";
import type { RuleKind, SourceView } from "../../ipc/bindings";
import { Tip } from "../../ui/Tip";

export const POLICY_HELP = {
  upload:
    "Upload as-is (default): each file is uploaded individually under its own name. Only files matched by an Archive rule are packed into zip Archives; Ignore rules skip files.",
  archive:
    "Archive: every file that no rule keeps or ignores is packed into zip Archives, one per group (and run). Keep rules let chosen files still go up as-is; Ignore rules skip files.",
};

const RULE_ORDER: RuleKind[] = ["ignore", "keep", "archive"];
const RULE_BADGE: Record<RuleKind, string> = { ignore: "bad", keep: "good", archive: "warn" };

export function SourcePicker({
  sources,
  selected,
  onChange,
}: {
  sources: SourceView[];
  selected: string[];
  onChange(selected: string[]): void;
}) {
  const [rulesOf, setRulesOf] = useState<string | null>(null);
  const toggle = (name: string) =>
    onChange(selected.includes(name) ? selected.filter((n) => n !== name) : [...selected, name]);

  return (
    <fieldset className="card sources" aria-label="Sources">
      <div className="row">
        <b>Sources</b>
        <span className="grow" />
        <button className="link muted" onClick={() => onChange(sources.map((s) => s.name))}>
          all
        </button>
        <button className="link muted" onClick={() => onChange([])}>
          none
        </button>
      </div>
      {sources.map((s) => (
        <div key={s.name}>
          <div className="row">
            <label className="check">
              <input type="checkbox" checked={selected.includes(s.name)} onChange={() => toggle(s.name)} />
              {s.name}
            </label>
            <span className="badge">{s.policy === "upload" ? "upload as-is" : "archive"}</span>
            <Tip text={POLICY_HELP[s.policy]} />
            {!s.enabled && <span className="muted small">disabled</span>}
            <span className="grow" />
            <button
              className="link muted small"
              aria-expanded={rulesOf === s.name}
              aria-label={`rules of ${s.name}`}
              onClick={() => setRulesOf(rulesOf === s.name ? null : s.name)}
            >
              {rulesOf === s.name ? "▾" : "▸"} rules
            </button>
          </div>
          {rulesOf === s.name && <RulesView source={s} />}
        </div>
      ))}
      <div className="muted small">Applies to Upload now and Dry Run</div>
    </fieldset>
  );
}

export function RulesView({ source }: { source: SourceView }) {
  const rules = RULE_ORDER.flatMap((k) => source.rules.filter((r) => r.kind === k));
  return (
    <ul className="rulesview" aria-label={`Rules of ${source.name}`}>
      <li className="muted small">
        Order of effect: Ignore, Keep, Archive, then the policy ({source.policy === "upload" ? "upload as-is" : "archive"})
        {source.profile ? ` · profile ${source.profile}` : ""} · to <span className="mono">{source.remotePath}</span>
      </li>
      {rules.length === 0 && source.ignorePatterns.length === 0 && (
        <li className="muted small">
          No rules: {source.policy === "upload" ? "every file is uploaded as-is." : "every file is packed into Archives."}
        </li>
      )}
      {source.ignorePatterns.map((p) => (
        <li key={`i-${p}`} className="small">
          <span className="badge bad">ignore</span> <span className="mono">{p}</span>
        </li>
      ))}
      {rules.map((r, i) => (
        <li key={i} className="small">
          <span className={`badge ${RULE_BADGE[r.kind]}`}>{r.kind}</span> <span className="mono">{r.pattern}</span>
          {r.name && <span className="muted"> → {r.name}</span>}
          {r.companion && <span className="muted"> + companion {r.companion}</span>}
        </li>
      ))}
      {source.groupPattern && (
        <li className="small">
          <span className="badge">group</span> <span className="mono">{source.groupPattern}</span>
        </li>
      )}
      {source.runPattern && (
        <li className="small">
          <span className="badge">run</span> <span className="mono">{source.runPattern}</span>
        </li>
      )}
    </ul>
  );
}
