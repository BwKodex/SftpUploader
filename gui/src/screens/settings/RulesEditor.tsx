// The rule editor: Ignore, Keep and Archive rules with the live pattern
// check. A Source's rules concatenate: the machine's first (editable only
// when the Machine Config is writable), then the user's own.
import type { Layer, RuleKind, SettingView_Serialize, Value } from "../../ipc/bindings";
import { Tip } from "../../ui/Tip";
import type { Draft } from "./draft";
import { itemsOf, setItems } from "./draft";
import { PatternCheckLine } from "./fields";

export const RULE_HELP: Record<RuleKind, string> = {
  ignore: "Ignore: matching files are never uploaded or packed. Wins over Keep and Archive.",
  keep: "Keep: matching files go up as-is even under the Archive policy. An optional companion (a path template such as {dir}/{stem}.tif) names the data file it follows.",
  archive: "Archive: matching files are packed into zip Archives; the rule name fills {rule} in the Archive name.",
};

export interface RuleValue {
  kind: RuleKind;
  pattern: string;
  name?: string | null;
  companion?: string | null;
}

export function asRule(v: Value): RuleValue {
  const o = (v && typeof v === "object" && !Array.isArray(v) ? v : {}) as Record<string, Value>;
  return {
    kind: (o.kind as RuleKind) ?? "ignore",
    pattern: String(o.pattern ?? ""),
    name: (o.name as string | null | undefined) ?? null,
    companion: (o.companion as string | null | undefined) ?? null,
  };
}

/** A rule as TOML wants it: no empty optional fields. */
export function ruleValue(r: RuleValue): Value {
  const out: Record<string, Value> = { kind: r.kind, pattern: r.pattern };
  if (r.kind === "archive" && r.name) out.name = r.name;
  if (r.kind === "keep" && r.companion) out.companion = r.companion;
  return out;
}

/** An editable list of rules. */
export function RuleList({
  label,
  rules,
  editable,
  source,
  onChange,
}: {
  label: string;
  rules: RuleValue[];
  editable: boolean;
  source: string | null;
  onChange(rules: RuleValue[]): void;
}) {
  const update = (i: number, patch: Partial<RuleValue>) => onChange(rules.map((r, j) => (j === i ? { ...r, ...patch } : r)));
  return (
    <div className="rulelist" role="group" aria-label={label}>
      <div className="small muted">{label}</div>
      {rules.length === 0 && <div className="small muted">No rules.</div>}
      {rules.map((r, i) => (
        <div className="row ruleline" key={i}>
          <select aria-label="Rule kind" value={r.kind} disabled={!editable} onChange={(e) => update(i, { kind: e.target.value as RuleKind })}>
            <option value="ignore">ignore</option>
            <option value="keep">keep</option>
            <option value="archive">archive</option>
          </select>
          <Tip text={RULE_HELP[r.kind]} />
          <input
            aria-label="Rule pattern"
            className="mono wide"
            placeholder="regex, e.g. \.tmp$"
            value={r.pattern}
            disabled={!editable}
            onChange={(e) => update(i, { pattern: e.target.value })}
          />
          {r.kind === "archive" && (
            <input aria-label="Rule name" placeholder="rule name" value={r.name ?? ""} disabled={!editable} onChange={(e) => update(i, { name: e.target.value })} />
          )}
          {r.kind === "keep" && (
            <input
              aria-label="Companion"
              className="mono"
              placeholder="companion of (optional)"
              value={r.companion ?? ""}
              disabled={!editable}
              onChange={(e) => update(i, { companion: e.target.value })}
            />
          )}
          {editable && (
            <button aria-label={`Remove rule ${i + 1}`} onClick={() => onChange(rules.filter((_, j) => j !== i))}>
              Remove
            </button>
          )}
          <PatternCheckLine source={source} settingKey={source ? `source[${source}].rules` : null} pattern={r.pattern} />
        </div>
      ))}
      {editable && <button onClick={() => onChange([...rules, { kind: "ignore", pattern: "" }])}>+ Add rule</button>}
    </div>
  );
}

/** A Source's rules, machine then the user's own. */
export function SourceRules({
  setting,
  source,
  own,
  machineWritable,
  draft,
  onDraft,
}: {
  setting: SettingView_Serialize;
  source: string;
  own: boolean;
  machineWritable: boolean;
  draft: Draft;
  onDraft(d: Draft): void;
}) {
  if (setting.locked) {
    return <div className="muted small">Rules are locked by {setting.lockedBy ?? "the environment"}.</div>;
  }
  const list = (layer: Layer) => itemsOf(setting, layer, draft).map(asRule);
  const change = (layer: Layer) => (rules: RuleValue[]) => onDraft(setItems(draft, layer, setting.key, rules.map(ruleValue)));
  const machine = list("machine");
  return (
    <div className="card rules">
      <div className="row">
        <b>Rules</b>
        <Tip text="Regular expressions on the Source-relative path (Rust dialect: no lookaround or backreferences). Precedence: Ignore, then Keep, then Archive, then the Source's policy. Your rules come after the machine's." />
      </div>
      {!own && (machine.length > 0 || machineWritable) && (
        <RuleList
          label={machineWritable ? "Machine rules" : "Machine rules (read-only for you)"}
          rules={machine}
          editable={machineWritable}
          source={source}
          onChange={change("machine")}
        />
      )}
      <RuleList label={own ? "Rules" : "Your rules"} rules={list("user")} editable source={source} onChange={change("user")} />
    </div>
  );
}
