// The Settings screen: one Save and Discard for every edit (the backend
// validates the merged result before writing anything); Destination,
// Sources (add, edit, remove your own; overrides with revert), rules with
// the pattern check, packaging profiles, write-only Secrets, logging, the
// log folder and the diagnostics export.
import { useCallback, useEffect, useState } from "react";
import type { ScreenProps } from "../../app/screens";
import { commands } from "../../ipc/bindings";
import type {
  ConnectionTest_Serialize,
  Layer,
  Problem,
  ProfileView_Serialize,
  SettingView_Serialize,
  SettingsView_Serialize,
  Value,
} from "../../ipc/bindings";
import { asAppError } from "../../run/RunContext";
import { Tip } from "../../ui/Tip";
import { DiagnosticsDialog } from "./DiagnosticsDialog";
import type { Draft, NewSource } from "./draft";
import { EMPTY, changeCount, toEdits, valueOf } from "./draft";
import { SettingField, rel } from "./fields";
import { ProfilesSection } from "./Profiles";
import { SourceRules } from "./RulesEditor";
import { SecretsSection } from "./Secrets";

/** A Source card's fields, by Source type (`after_upload` targets follow it too). */
const sourceFields = (type: string) => [
  "type",
  ...(type === "s3" ? ["endpoint", "bucket", "prefix", "region", "force_path_style"] : ["directory"]),
  "remote_path",
  "packaging_policy",
  "profile",
  "enabled",
  "group_pattern",
  "run_pattern",
  "ignore.files",
  "ignore.patterns",
  "scan.min_file_age_seconds",
  "scan.modified_before",
  "after_upload.on_success",
  "after_upload.on_failure",
];
const LOGGING = ["logging.level", "ui.log_level", "logging.format", "logging.console", "logging.retain_days", "logging.directory"];
const HIDDEN = ["ui.theme"];

const WHERE: Record<Layer, string> = { default: "defaults", machine: "the Machine Config", user: "your overrides", env: "", flag: "" };

function Problems({ problems, title }: { problems: Problem[]; title: string }) {
  if (problems.length === 0) return null;
  return (
    <div role="alert" aria-label={title}>
      <b>{title}</b>
      <ul className="problems">
        {problems.map((p, i) => (
          <li key={i} className={p.severity === "error" ? "bad" : "warnrow"}>
            {p.severity}: {p.keyPath && <span className="mono">{p.keyPath}</span>} {p.message}
            {p.suggestion && <span className="muted"> ({p.suggestion})</span>}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Test connection: one connection to the saved Destination. */
function ConnectionCheck({ unsaved }: { unsaved: boolean }) {
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<(ConnectionTest_Serialize & { unsaved: boolean }) | null>(null);
  const run = async () => {
    setTesting(true);
    try {
      setResult({ ...(await commands.testConnection()), unsaved });
    } catch (e) {
      setResult({ ok: false, message: asAppError(e).message, presentedHostKey: null, unsaved });
    } finally {
      setTesting(false);
    }
  };
  return (
    <div className="row">
      <button disabled={testing} onClick={run}>
        {testing ? "Testing…" : "Test connection"}
      </button>
      {result && (
        <div role="status" aria-label="Connection" className={`small ${result.ok ? "good" : "bad"}`}>
          {result.message}
          {result.presentedHostKey && (
            <div>
              The server presents host key <span className="mono">{result.presentedHostKey}</span>; check it with the server's
              administrator, then set it as the host key fingerprint.
            </div>
          )}
          {result.unsaved && <div className="muted">Tested with the saved settings; your unsaved changes were not used.</div>}
        </div>
      )}
    </div>
  );
}

export function SettingsScreen(_props: ScreenProps) {
  const [view, setView] = useState<SettingsView_Serialize | null>(null);
  const [profiles, setProfiles] = useState<ProfileView_Serialize[]>([]);
  const [draft, setDraft] = useState<Draft>(EMPTY);
  const [problems, setProblems] = useState<Problem[] | null>(null);
  const [message, setMessage] = useState<{ text: string; error: boolean } | null>(null);
  const [saving, setSaving] = useState(false);
  const [diagnostics, setDiagnostics] = useState(false);
  const [adding, setAdding] = useState<NewSource>({ name: "", fields: {} });

  const report = useCallback((text: string, error = false) => setMessage({ text, error }), []);
  const reload = useCallback(() => {
    commands.settingsView().then(setView, (e) => report(asAppError(e).message, true));
    commands.listProfiles().then(setProfiles, (e) => report(asAppError(e).message, true));
  }, [report]);
  useEffect(reload, [reload]);

  if (!view) {
    return (
      <div>
        <h2>Settings</h2>
        {message && <div className="alert">{message.text}</div>}
      </div>
    );
  }

  const count = changeCount(draft);
  const onDraft = (d: Draft) => {
    setDraft(d);
    setProblems(null);
  };
  const save = async () => {
    setSaving(true);
    try {
      const outcome = await commands.saveSettings(toEdits(draft));
      if (outcome.saved) {
        setDraft(EMPTY);
        const where = outcome.writtenTo.map((l) => WHERE[l]).filter(Boolean);
        report(where.length ? `Saved to ${where.join(" and ")}.` : outcome.profilesSaved.length ? "Profiles saved." : "Saved.");
        setProblems(outcome.problems.length ? outcome.problems : null);
        reload();
      } else {
        report("Not saved: fix the errors below.", true);
        setProblems(outcome.problems);
      }
    } catch (e) {
      report(asAppError(e).message, true);
    } finally {
      setSaving(false);
    }
  };
  const check = async () => {
    try {
      const found = await commands.validateSettings(toEdits(draft));
      setProblems(found);
      report(found.some((p) => p.severity === "error") ? "The settings have errors." : "No errors.", found.some((p) => p.severity === "error"));
    } catch (e) {
      report(asAppError(e).message, true);
    }
  };

  const byKey = (key: string) => view.settings.find((s) => s.key === key);
  const field = (s: SettingView_Serialize | undefined, extra: { source?: string; choices?: string[]; sourceType?: string } = {}) =>
    s && <SettingField key={s.key} setting={s} draft={draft} onDraft={onDraft} {...extra} />;
  const profileNames = [...new Set([...profiles.map((p) => p.name), ...Object.keys(draft.profiles)])];
  const shown = new Set([...LOGGING, ...HIDDEN]);
  const destination = view.settings.filter((s) => s.key.startsWith("sftp."));
  const rest = view.settings.filter((s) => !s.key.startsWith("sftp.") && !shown.has(s.key));

  const addSource = () => {
    const name = adding.name.trim();
    if (!name) return;
    if (view.sources.some((s) => s.name === name) || draft.added.some((s) => s.name === name)) {
      report(`A Source named "${name}" already exists.`, true);
      return;
    }
    const fields = Object.fromEntries(Object.entries(adding.fields).filter(([, v]) => v !== "" && v !== null)) as Record<string, Value>;
    onDraft({ ...draft, added: [...draft.added, { name, fields }] });
    setAdding({ name: "", fields: {} });
  };
  const addingS3 = adding.fields.type === "s3";
  const addField = (k: string) => (e: { target: { value: string } }) => setAdding({ ...adding, fields: { ...adding.fields, [k]: e.target.value } });

  return (
    <div className="settings">
      <div className="row savebar">
        <h2>Settings</h2>
        <div className="grow" />
        {count > 0 && <span className="muted">{count} unsaved change{count === 1 ? "" : "s"}</span>}
        <button onClick={check}>Check</button>
        <button disabled={count === 0 || saving} onClick={() => onDraft(EMPTY)}>
          Discard
        </button>
        <button className="primary" disabled={count === 0 || saving} onClick={save}>
          Save
        </button>
      </div>
      {view.openError && <div className="alert">{view.openError}</div>}
      <div className="note small">
        Machine Config <span className="mono">{view.machineConfigPath ?? "none"}</span> is{" "}
        <b>{view.machineConfigWritable ? "writable" : "read-only for this account"}</b>.
        {!view.machineConfigWritable && (
          <>
            {" "}
            Your changes are saved as <b>your overrides</b> in <span className="mono">{view.userOverridesPath ?? "(no per-account folder)"}</span>; they
            apply only to you and can be reverted.
          </>
        )}
      </div>
      {message && (
        <div className={message.error ? "alert" : "card result good"} role="status">
          {message.text}
        </div>
      )}
      {problems && <Problems problems={problems} title="Problems" />}

      <section aria-labelledby="dest-h">
        <h3 id="dest-h">Destination</h3>
        <div className="fields">{destination.map((s) => field(s))}</div>
        <ConnectionCheck unsaved={count > 0} />
      </section>

      <section aria-labelledby="sources-h">
        <h3 id="sources-h">Sources</h3>
        {view.sources.map((source) => {
          const removed = draft.removed.includes(source.name);
          const f = (k: string) => source.fields.find((x) => rel(x.key) === k);
          const typeField = f("type");
          const type = typeField ? String(valueOf(typeField, draft) ?? "directory") : "directory";
          return (
            <div key={source.name} className="card" role="group" aria-label={`Source ${source.name}`}>
              <div className="row">
                <b>{source.name}</b>
                <span className={`badge ${source.own ? "warn" : ""}`}>{source.own ? "your Source" : "machine"}</span>
                <div className="grow" />
                {removed ? (
                  <>
                    <span className="badge bad">removed on save</span>
                    <button onClick={() => onDraft({ ...draft, removed: draft.removed.filter((n) => n !== source.name) })}>Undo remove</button>
                  </>
                ) : (
                  source.removable && (
                    <button aria-label={`Remove ${source.name}`} onClick={() => onDraft({ ...draft, removed: [...draft.removed, source.name] })}>
                      Remove
                    </button>
                  )
                )}
              </div>
              {!removed && (
                <>
                  <div className="fields">
                    {sourceFields(type).map((k) => field(f(k), { source: source.name, sourceType: type, choices: k === "profile" ? profileNames : undefined }))}
                  </div>
                  {f("rules") && (
                    <SourceRules
                      setting={f("rules")!}
                      source={source.name}
                      own={source.own}
                      machineWritable={view.machineConfigWritable}
                      draft={draft}
                      onDraft={onDraft}
                    />
                  )}
                </>
              )}
            </div>
          );
        })}
        {draft.added.map((s) => (
          <div key={s.name} className="card" role="group" aria-label={`New Source ${s.name}`}>
            <div className="row">
              <b>{s.name}</b> <span className="badge info">added on save</span>
              <span className="mono small">{String(s.fields.directory ?? s.fields.bucket ?? "")}</span>
              <div className="grow" />
              <button onClick={() => onDraft({ ...draft, added: draft.added.filter((x) => x.name !== s.name) })}>Undo add</button>
            </div>
          </div>
        ))}
        <div className="card" role="group" aria-label="Add Source">
          <div className="row">
            <b>Add Source</b>
            <span className="muted small">
              {view.machineConfigWritable ? "saved to the Machine Config (every account)" : "saved to your overrides: only you will see it"}
            </span>
          </div>
          <div className="row">
            <input aria-label="New Source name" placeholder="name" value={adding.name} onChange={(e) => setAdding({ ...adding, name: e.target.value })} />
            <select
              aria-label="New Source type"
              value={addingS3 ? "s3" : "directory"}
              onChange={(e) => {
                const { type: _t, directory: _d, bucket: _b, ...rest } = adding.fields;
                setAdding({ ...adding, fields: e.target.value === "s3" ? { ...rest, type: "s3" } : rest });
              }}
            >
              <option value="directory">local folder</option>
              <option value="s3">S3 bucket</option>
            </select>
            {addingS3 ? (
              <input aria-label="New Source bucket" className="mono" placeholder="bucket" value={String(adding.fields.bucket ?? "")} onChange={addField("bucket")} />
            ) : (
              <input aria-label="New Source folder" className="mono" placeholder="local folder" value={String(adding.fields.directory ?? "")} onChange={addField("directory")} />
            )}
            <input aria-label="New Source remote path" className="mono" placeholder="remote path" value={String(adding.fields.remote_path ?? "")} onChange={addField("remote_path")} />
            <select aria-label="New Source policy" value={String(adding.fields.packaging_policy ?? "upload")} onChange={addField("packaging_policy")}>
              <option value="upload">upload as-is</option>
              <option value="archive">archive</option>
            </select>
            <Tip text="Upload as-is: each file goes up under its own name; only Archive rules pack files. Archive: every file no rule keeps or ignores is packed into zip Archives per group." />
            <button disabled={!adding.name.trim() || !(addingS3 ? adding.fields.bucket : adding.fields.directory)} onClick={addSource}>
              Add
            </button>
          </div>
        </div>
      </section>

      <ProfilesSection profiles={profiles} draft={draft} onDraft={onDraft} reload={reload} report={report} />

      <section aria-labelledby="logs-h">
        <h3 id="logs-h">
          Logs and diagnostics{" "}
          <Tip text="Logs are private to this machine and account; they may contain real file names. The diagnostics export is a masked bundle you can share; you see what it includes before saving." />
        </h3>
        <div className="fields">{LOGGING.map((k) => field(byKey(k)))}</div>
        <div className="row">
          <span className="muted small">Log folder: <span className="mono">{view.logDir ?? "unknown"}</span></span>
          <button onClick={() => commands.openLogFolder().catch((e) => report(asAppError(e).message, true))}>Open log folder</button>
          <button onClick={() => setDiagnostics(true)}>Export diagnostics…</button>
        </div>
      </section>

      <SecretsSection report={report} />

      <section aria-labelledby="more-h">
        <details>
          <summary>
            <h3 id="more-h" className="inline">
              More settings
            </h3>
          </summary>
          <div className="fields">{rest.map((s) => field(s))}</div>
        </details>
      </section>

      {view.problems.length > 0 && <Problems problems={view.problems} title="Problems in the saved configuration" />}
      {diagnostics && <DiagnosticsDialog onClose={() => setDiagnostics(false)} />}
    </div>
  );
}
