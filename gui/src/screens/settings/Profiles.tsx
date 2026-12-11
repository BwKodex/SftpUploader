// Packaging profiles: list, create, import, export, duplicate, delete, and
// the profile editor. Edits are part of the screen's one Save (version
// bumped, SHA-256 recomputed); the file operations act at once.
import { open, save } from "@tauri-apps/plugin-dialog";
import { useState } from "react";
import { commands } from "../../ipc/bindings";
import type { ProfileDraft_Deserialize, ProfileView_Serialize } from "../../ipc/bindings";
import { asAppError } from "../../run/RunContext";
import { Tip } from "../../ui/Tip";
import type { Draft } from "./draft";
import { PatternCheckLine } from "./fields";
import { RuleList, asRule, ruleValue } from "./RulesEditor";

const NAME = /^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/;

function emptyProfile(name: string): ProfileDraft_Deserialize {
  return { name, groupPattern: null, runPattern: null, compressPatterns: [], largeFileWarnMib: null, rules: [], maskPatterns: [] };
}

const keyOf = (p: { name: string; folder: string }) => `${p.folder}:${p.name}`;

export function ProfilesSection({
  profiles,
  draft,
  onDraft,
  reload,
  report,
}: {
  profiles: ProfileView_Serialize[];
  draft: Draft;
  onDraft(d: Draft): void;
  reload(): void;
  report(message: string, error?: boolean): void;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  const [newName, setNewName] = useState("");
  const [copyName, setCopyName] = useState("");
  const pending = Object.values(draft.profiles).filter((p) => !profiles.some((x) => x.name === p.profile.name && x.folder === p.folder));
  const rows = [
    ...profiles,
    ...pending.map(
      (p): ProfileView_Serialize => ({
        name: p.profile.name,
        folder: p.folder,
        path: "",
        version: null,
        sha256: null,
        usedBy: [],
        editable: true,
        error: null,
        profile: null,
      }),
    ),
  ];
  const current = rows.find((p) => keyOf(p) === selected) ?? null;
  const edited = current ? draft.profiles[current.name] : undefined;
  const value: ProfileDraft_Deserialize | null = current
    ? (edited?.profile ?? (current.profile as ProfileDraft_Deserialize | null) ?? emptyProfile(current.name))
    : null;
  const change = (patch: Partial<ProfileDraft_Deserialize>) => {
    if (!current || !value) return;
    onDraft({ ...draft, profiles: { ...draft.profiles, [current.name]: { profile: { ...value, ...patch }, folder: current.folder } } });
  };

  const act = async (work: () => Promise<unknown>, done: string) => {
    try {
      await work();
      report(done);
      reload();
    } catch (e) {
      report(asAppError(e).message, true);
    }
  };

  const create = () => {
    const name = newName.trim();
    if (!NAME.test(name) || rows.some((p) => p.name === name && p.folder === "user")) {
      report(`"${name}" is not a usable new profile name (letters, digits, . _ -)`, true);
      return;
    }
    onDraft({ ...draft, profiles: { ...draft.profiles, [name]: { profile: emptyProfile(name), folder: "user" } } });
    setSelected(`user:${name}`);
    setNewName("");
  };

  const importFile = async () => {
    const path = await open({ multiple: false, directory: false, filters: [{ name: "Packaging profile", extensions: ["toml"] }] });
    if (typeof path !== "string") return;
    await act(() => commands.importProfile(path, false), "Profile imported into your own profiles.");
  };

  const exportFile = async (p: ProfileView_Serialize) => {
    const path = await save({ defaultPath: `${p.name}.toml`, filters: [{ name: "Packaging profile", extensions: ["toml"] }] });
    if (!path) return;
    await act(() => commands.exportProfile(p.name, p.folder, path), `Exported to ${path}.`);
  };

  return (
    <section aria-labelledby="profiles-h">
      <h3 id="profiles-h">
        Packaging profiles{" "}
        <Tip text="A profile is a shared, versioned file of patterns only (rules, grouping, masking, compression, large-file threshold). A Source's own rules come after its profile's. The name, version and SHA-256 go into each Manifest." />
      </h3>
      <table aria-label="Packaging profiles">
        <thead>
          <tr>
            <th>Name</th>
            <th>Version</th>
            <th>Used by</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {rows.map((p) => (
            <tr key={keyOf(p)} className={keyOf(p) === selected ? "sel" : ""}>
              <td>
                <b>{p.name}</b> <span className={`badge ${p.folder === "user" ? "warn" : ""}`}>{p.folder === "user" ? "yours" : "machine"}</span>
                {p.error && <div className="bad small">{p.error}</div>}
              </td>
              <td>{p.version === null ? <span className="muted">new</span> : `v${p.version}`}</td>
              <td>{p.usedBy.join(", ") || <span className="muted">unused</span>}</td>
              <td>
                <button onClick={() => setSelected(keyOf(p) === selected ? null : keyOf(p))}>
                  {keyOf(p) === selected ? "Close" : p.editable ? `Edit ${p.name}` : `View ${p.name}`}
                </button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="row">
        <input aria-label="New profile name" placeholder="new profile name" value={newName} onChange={(e) => setNewName(e.target.value)} />
        <button onClick={create} disabled={!newName.trim()}>
          + New profile
        </button>
        <button onClick={importFile}>Import…</button>
        <span className="muted small">Profiles you create or import are your own.</span>
      </div>
      {current && value && (
        <div className="card" role="group" aria-label={`Profile ${current.name}`}>
          <div className="row">
            <b>{current.name}</b>
            {current.version !== null && <span className="badge">v{current.version}{edited ? ` → v${current.version + 1} on save` : ""}</span>}
            <div className="grow" />
            {current.version !== null && <button onClick={() => exportFile(current)}>Export…</button>}
            {current.version !== null && (
              <>
                <input aria-label="Copy name" placeholder="copy name" value={copyName} onChange={(e) => setCopyName(e.target.value)} />
                <button
                  disabled={!NAME.test(copyName.trim())}
                  onClick={() => act(() => commands.duplicateProfile(current.name, copyName.trim()), `Duplicated as ${copyName.trim()}.`).then(() => setCopyName(""))}
                >
                  Duplicate
                </button>
              </>
            )}
            {current.version !== null && current.editable && (
              <button
                className="danger"
                disabled={current.usedBy.length > 0}
                title={current.usedBy.length ? `In use by ${current.usedBy.join(", ")}` : ""}
                onClick={() => act(() => commands.deleteProfile(current.name, current.folder), `Deleted ${current.name}.`).then(() => setSelected(null))}
              >
                Delete
              </button>
            )}
          </div>
          {!current.editable && <div className="muted small">Read-only: a machine profile and the Machine Config is not writable for you. Duplicate it to edit your own copy.</div>}
          <div className="grid2">
            <label htmlFor="p-group">Group pattern</label>
            <span>
              <input id="p-group" className="mono wide" disabled={!current.editable} value={value.groupPattern ?? ""} onChange={(e) => change({ groupPattern: e.target.value || null })} />
              {value.groupPattern && <PatternCheckLine source={null} settingKey="source[].group_pattern" pattern={value.groupPattern} />}
            </span>
            <label htmlFor="p-run">Run pattern</label>
            <span>
              <input id="p-run" className="mono wide" disabled={!current.editable} value={value.runPattern ?? ""} onChange={(e) => change({ runPattern: e.target.value || null })} />
              {value.runPattern && <PatternCheckLine source={null} settingKey="source[].run_pattern" pattern={value.runPattern} />}
            </span>
            <label htmlFor="p-compress">
              Compress patterns <Tip text="Archive members matching one of these are stored deflate-compressed; others are stored as-is." />
            </label>
            <textarea
              id="p-compress"
              className="mono"
              rows={Math.max(2, value.compressPatterns.length + 1)}
              disabled={!current.editable}
              placeholder="one regex per line"
              value={value.compressPatterns.join("\n")}
              onChange={(e) => change({ compressPatterns: e.target.value.split("\n") })}
            />
            <label htmlFor="p-mask">
              Mask patterns <Tip text="For the shareable Plan Summary only: text matching a pattern is replaced by its token, so no real identifiers leave the machine. One `pattern => token` per line." />
            </label>
            <textarea
              id="p-mask"
              className="mono"
              rows={Math.max(2, value.maskPatterns.length + 1)}
              disabled={!current.editable}
              placeholder="regex => {token}"
              value={value.maskPatterns.map((m) => `${m.pattern} => ${m.token}`).join("\n")}
              onChange={(e) =>
                change({
                  maskPatterns: e.target.value
                    .split("\n")
                    .map((l) => l.split(" => "))
                    .map(([pattern, token]) => ({ pattern: pattern ?? "", token: token ?? "" })),
                })
              }
            />
            <label htmlFor="p-large">Large-file warning (MiB)</label>
            <input
              id="p-large"
              type="number"
              min={0}
              disabled={!current.editable}
              value={value.largeFileWarnMib ?? ""}
              onChange={(e) => change({ largeFileWarnMib: e.target.value === "" ? null : Number(e.target.value) })}
            />
          </div>
          <RuleList
            label="Profile rules"
            rules={value.rules.map((r) => asRule(r as never))}
            editable={current.editable}
            source={null}
            onChange={(rules) => change({ rules: rules.map((r) => ruleValue(r) as never) })}
          />
          <div className="muted small">Saved with the Save button; the version goes up and the SHA-256 is recomputed.</div>
        </div>
      )}
    </section>
  );
}
