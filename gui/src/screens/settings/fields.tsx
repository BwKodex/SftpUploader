// One setting's control (by its kind), with its lock, layer and override
// state; and the live pattern check of pattern inputs.
import { useEffect, useId, useState } from "react";
import { commands } from "../../ipc/bindings";
import type { PatternCheck, SettingView_Serialize, Value } from "../../ipc/bindings";
import { Tip } from "../../ui/Tip";
import type { Draft } from "./draft";
import { itemsKey, itemsOf, revert, setItems, setValue, valueOf } from "./draft";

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
  type: "Source type",
  endpoint: "Endpoint",
  bucket: "Bucket",
  prefix: "Prefix",
  region: "Region",
  force_path_style: "Path-style addressing",
  "ignore.files": "Ignore files",
  "ignore.patterns": "Ignore patterns",
  "scan.min_file_age_seconds": "Minimum file age (s)",
  "scan.modified_before": "Only files modified before",
  "after_upload.on_success": "After success",
  "after_upload.on_failure": "After failure",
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
  endpoint: "The S3 server's address; empty means AWS for the region.",
  prefix: "Only objects under this key prefix (a folder: `batch` does not match `batchmate.txt`).",
  force_path_style: "Needed for an IP address endpoint or a bucket name with dots.",
  "ignore.files": "File names never uploaded, one per line (besides the built-in junk list).",
  "ignore.patterns": "Regex patterns of paths never uploaded, one per line.",
  "scan.min_file_age_seconds": "Files changed more recently than this are Too Recent: held back until a later Run.",
  "scan.modified_before": "Only files last modified before this time (RFC 3339) are uploaded.",
  "after_upload.on_success":
    "Post-upload Move: move each delivered file out of the Source (plain files; Archive members stay). Never overwrites; the original is removed only after its copy is checked.",
  "after_upload.on_failure": "Post-upload Move of files that failed: move them out of the Source for someone to look at.",
};

/** A concatenated list (ignore files and patterns): the editable layer's
 * own items, one per line, after the other layers' items it adds to. */
function ListControl(props: { id: string; setting: SettingView_Serialize; draft: Draft; onDraft(d: Draft): void; disabled: boolean }) {
  const { id, setting, draft, onDraft } = props;
  const target = setting.editTarget;
  const mine = target ? itemsOf(setting, target, draft).map(show) : [];
  const [text, setText] = useState(mine.join("\n"));
  const pending = target !== null && itemsKey(target, setting.key) in draft.items;
  useEffect(() => {
    // Saved or discarded: show the saved items again.
    if (!pending) setText(mine.join("\n"));
  }, [pending, setting]);
  const others = (setting.items ?? []).filter((i) => i.layer !== target).map((i) => show(i.value));
  return (
    <span>
      {others.length > 0 && (
        <span className="muted small">
          Also applied: <span className="mono">{others.join(", ")}</span>
        </span>
      )}
      <textarea
        id={id}
        className="mono"
        rows={Math.max(2, text.split("\n").length + 1)}
        disabled={props.disabled || target === null}
        placeholder="one per line"
        value={text}
        onChange={(e) => {
          setText(e.target.value);
          if (target) onDraft(setItems(draft, target, setting.key, e.target.value.split("\n").filter((l) => l.trim() !== "")));
        }}
      />
    </span>
  );
}

type MoveTarget = { action?: string; path?: string; bucket?: string; prefix?: string };

/** `after_upload.*`: none, or a move to a folder (directory Source) or a
 * bucket prefix (S3 Source). */
function MoveControl(props: { id: string; label: string; value: Value; s3: boolean; disabled: boolean; set(v: Value): void }) {
  const { id, label, s3, disabled, set } = props;
  const value = (props.value && typeof props.value === "object" && !Array.isArray(props.value) ? props.value : {}) as MoveTarget;
  const action = value.action ?? "none";
  const update = (key: keyof MoveTarget, text: string) => {
    const next: MoveTarget = { ...value, [key]: text };
    if (text === "") delete next[key];
    set(next as Value);
  };
  const input = (key: "path" | "bucket" | "prefix", what: string, placeholder: string) => (
    <input
      aria-label={`${label}: ${what}`}
      className="mono"
      placeholder={placeholder}
      disabled={disabled}
      value={value[key] ?? ""}
      onChange={(e) => update(key, e.target.value)}
    />
  );
  return (
    <span className="row">
      <select id={id} value={action} disabled={disabled} onChange={(e) => set((e.target.value === "move" ? { action: "move" } : { action: "none" }) as Value)}>
        <option value="none">leave the files</option>
        <option value="move">move</option>
      </select>
      {action === "move" &&
        (s3 ? (
          <>
            {input("bucket", "target bucket", "same bucket")}
            {input("prefix", "target prefix", "done/")}
          </>
        ) : (
          input("path", "target folder", "/path/outside/the/source")
        ))}
    </span>
  );
}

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
  /** The Source's type (`after_upload` targets differ). */
  sourceType?: string;
}

/** One setting: label, control, and lock or override notes. */
export function SettingField({ setting, draft, onDraft, source, choices, sourceType }: FieldProps) {
  const id = useId();
  const value = valueOf(setting, draft);
  const changed =
    setting.key in draft.sets ||
    draft.reverts.includes(setting.key) ||
    (setting.editTarget !== null && itemsKey(setting.editTarget, setting.key) in draft.items);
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
    control = <ListControl id={id} setting={setting} draft={draft} onDraft={onDraft} disabled={disabled} />;
  } else if (kind.type === "table" && rel(setting.key).startsWith("after_upload.")) {
    control = <MoveControl id={id} label={labelOf(setting.key)} value={value} s3={sourceType === "s3"} disabled={disabled} set={set} />;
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
