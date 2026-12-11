// One setting's control (by its kind), with its lock, layer and override
// state; and the live pattern check of pattern inputs.
import { useEffect, useId, useState } from "react";
import { commands } from "../../ipc/bindings";
import type { PatternCheck, SettingView_Serialize, Value } from "../../ipc/bindings";
import { Tip } from "../../ui/Tip";
import type { Draft } from "./draft";
import { revert, setValue, valueOf } from "./draft";

/** Friendly labels for the common settings; others show their key. */
export const LABELS: Record<string, string> = {
  "sftp.host": "Host",
  "sftp.port": "Port",
  "sftp.username": "User name",
  "sftp.auth_method": "Authentication",
  "sftp.private_key_path": "Private key file",
  "sftp.host_key_fingerprint": "Host key fingerprint",
  "sftp.remote_root": "Remote root",
  "sftp.key_exchange": "Key exchange",
  "logging.level": "Log file level",
  "logging.directory": "Log folder",
  "logging.retain_days": "Keep logs (days)",
  "logging.console": "Console output",
  "logging.format": "Log format",
  "ui.log_level": "Window log level",
  "ui.theme": "Theme",
  directory: "Local folder",
  remote_path: "Remote path",
  packaging_policy: "Packaging policy",
  profile: "Packaging profile",
  enabled: "Enabled",
  group_pattern: "Group pattern",
  run_pattern: "Run pattern",
};

export const HELP: Record<string, string> = {
  "sftp.key_exchange":
    "prefer: post-quantum key exchange when the server offers it, classical otherwise (logged). require: refuse servers without it. classical: never ask for it.",
  "sftp.host_key_fingerprint": "The server's pinned host key (SHA-256 or MD5). Empty: the first Run that connects asks.",
  "logging.level": "What goes into the log file. Logs stay on this machine and may contain real file names.",
  "ui.log_level": "What the window's log shows.",
  packaging_policy:
    "Upload as-is: each file goes up under its own name; only files an Archive rule matches are packed. Archive: every file no rule keeps or ignores is packed into zip Archives per group (and run). Ignore rules skip files.",
  group_pattern:
    "Optional regex with a named group (?<group>...): one Archive per group value. Files with no single group go to the run-level Archive.",
  run_pattern: "Optional regex with a named group (?<run>...): separates runs inside a group.",
};

/** The last part of a key path (`source[a].directory` -> `directory`). */
export const rel = (key: string) => key.replace(/^source\[[^\]]*\]\./, "");

export function labelOf(key: string): string {
  return LABELS[key] ?? LABELS[rel(key)] ?? key;
}

const show = (v: Value): string => (v === null || v === undefined ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));

interface FieldProps {
  setting: SettingView_Serialize;
  draft: Draft;
  onDraft(d: Draft): void;
  /** The Source the setting belongs to (pattern check). */
  source?: string;
  /** A select of these values instead of a text box (profile names). */
  choices?: string[];
}

/** One setting: label, control, and lock or override notes. */
export function SettingField({ setting, draft, onDraft, source, choices }: FieldProps) {
  const id = useId();
  const value = valueOf(setting, draft);
  const changed = setting.key in draft.sets || draft.reverts.includes(setting.key);
  const disabled = setting.locked;
  const set = (v: Value) => onDraft(setValue(draft, setting.key, v));
  const kind = setting.kind;
  let control;
  if (kind.type === "bool") {
    control = <input id={id} type="checkbox" checked={value === true} disabled={disabled} onChange={(e) => set(e.target.checked)} />;
  } else if (kind.type === "enum" || choices) {
    const values = choices ?? (kind.type === "enum" ? kind.values : []);
    control = (
      <select id={id} value={show(value)} disabled={disabled} onChange={(e) => set(e.target.value === "" ? null : e.target.value)}>
        {choices && <option value="">none</option>}
        {values.map((v) => (
          <option key={v} value={v}>
            {v}
          </option>
        ))}
      </select>
    );
  } else if (kind.type === "int") {
    control = (
      <input
        id={id}
        type="number"
        value={show(value)}
        disabled={disabled}
        min={kind.min ?? undefined}
        max={kind.max ?? undefined}
        onChange={(e) => set(e.target.value === "" ? null : Number(e.target.value))}
      />
    );
  } else if (kind.type === "stringList" || kind.type === "patternList") {
    const lines = Array.isArray(value) ? value.map(show) : [];
    control = (
      <textarea
        id={id}
        className="mono"
        rows={Math.max(2, lines.length + 1)}
        disabled={disabled}
        placeholder="one per line"
        value={lines.join("\n")}
        onChange={(e) => set(e.target.value.split("\n").filter((l) => l.trim() !== ""))}
      />
    );
  } else if (kind.type === "table") {
    control = (
      <code id={id} className="mono">
        {show(value) || "not set"}
      </code>
    );
  } else {
    control = (
      <input
        id={id}
        className={kind.type === "pattern" || kind.type === "path" ? "mono wide" : "wide"}
        value={show(value)}
        disabled={disabled}
        onChange={(e) => set(e.target.value === "" ? null : e.target.value)}
      />
    );
  }
  const help = HELP[setting.key] ?? HELP[rel(setting.key)];
  return (
    <div className="field">
      <span>
        <label htmlFor={id}>{labelOf(setting.key)}</label>
        {help && <Tip text={help} />}
      </span>
      <span className="control">
        {control}
        {kind.type === "pattern" && typeof value === "string" && value !== "" && (
          <PatternCheckLine source={source ?? null} settingKey={setting.key} pattern={value} />
        )}
      </span>
      <span className="muted small">
        {setting.locked ? (
          <span title={`Set by ${setting.lockedBy ?? "the environment"}`}>locked by {setting.lockedBy ?? "the environment"}</span>
        ) : setting.overridden && !draft.reverts.includes(setting.key) ? (
          <>
            <span className="badge warn">your override</span> machine: <span className="mono">{show(setting.machineValue) || "not set"}</span>{" "}
            <button className="link" onClick={() => onDraft(revert(draft, setting.key))}>
              Revert
            </button>
          </>
        ) : changed ? (
          <span className="badge info">changed</span>
        ) : null}
      </span>
    </div>
  );
}

/** The live check of a pattern: dialect errors and counts, never names. */
export function PatternCheckLine({ source, settingKey, pattern }: { source: string | null; settingKey: string | null; pattern: string }) {
  const [check, setCheck] = useState<PatternCheck | null>(null);
  useEffect(() => {
    if (!pattern) {
      setCheck(null);
      return;
    }
    let live = true;
    const timer = setTimeout(() => {
      commands.testPattern(source, settingKey, pattern).then(
        (c) => live && setCheck(c),
        () => live && setCheck(null),
      );
    }, 250);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [source, settingKey, pattern]);
  if (!check) return null;
  if (!check.ok) {
    return (
      <span className="bad small" role="status">
        {check.error}
        {check.suggestion && <span className="muted"> ({check.suggestion})</span>}
      </span>
    );
  }
  return (
    <span className="muted small" role="status">
      {check.files === 0
        ? "valid pattern"
        : `matches ${check.matched.toLocaleString()} of ${check.files.toLocaleString()}${check.truncated ? "+" : ""} files`}
      {check.captures !== null && check.files > 0 && `, ${check.captures} distinct values`}
    </span>
  );
}
