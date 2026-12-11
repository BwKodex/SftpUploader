// The Settings commands of the mock backend: an in-memory layered config
// that mirrors the Rust side closely enough for the screen's tests (where a
// save goes, overrides and revert, refused saves with problems, profiles,
// write-only Secrets, the pattern check and the diagnostics preview).
import type {
  ConnectionTest_Serialize,
  AppError,
  DiagnosticsPreview,
  Layer,
  PatternCheck_Serialize,
  Problem_Serialize,
  ProfileDraft_Deserialize,
  ProfileFolder,
  ProfileView_Serialize,
  SaveOutcome_Serialize,
  SecretView,
  SettingKind_Serialize,
  SettingView_Serialize,
  SettingsEdit_Deserialize,
  SettingsView_Serialize,
  Value,
} from "../bindings";

/** Returned by `handle` for a command this mock does not own. */
export const NOT_MINE = Symbol("not a settings command");

type Kind = SettingKind_Serialize;

const STR: Kind = { type: "string" };
const PATH: Kind = { type: "path" };
const BOOL: Kind = { type: "bool" };
const int = (min: number, max: number): Kind => ({ type: "int", min, max });
const en = (...values: string[]): Kind => ({ type: "enum", values });
const LEVELS = en("error", "warn", "info", "debug", "trace");

function setting(key: string, kind: Kind, value: Value, extra: Partial<SettingView_Serialize> = {}): SettingView_Serialize {
  return {
    key,
    kind,
    value,
    layer: value === null ? "default" : "machine",
    locked: false,
    lockedBy: null,
    machineValue: null,
    overridden: false,
    editTarget: "machine",
    items: null,
    ...extra,
  };
}

const TABLE: Kind = { type: "table" };

function sourceFields(
  name: string,
  own: boolean,
  f: { type?: string; directory: string | null; remote: string; policy: string; profile: string | null; rules: Value[]; bucket?: string },
): SettingView_Serialize[] {
  const layer: Layer = own ? "user" : "machine";
  const k = (rel: string) => `source[${name}].${rel}`;
  return [
    setting(k("type"), en("directory", "s3"), f.type ?? "directory", { layer: f.type ? layer : "default" }),
    setting(k("enabled"), BOOL, true, { layer: "default" }),
    setting(k("directory"), PATH, f.directory, { layer }),
    setting(k("follow_symlinks"), BOOL, false, { layer: "default" }),
    setting(k("endpoint"), STR, null),
    setting(k("bucket"), STR, f.bucket ?? null, { layer: f.bucket ? layer : "default" }),
    setting(k("prefix"), STR, null),
    setting(k("region"), STR, null),
    setting(k("force_path_style"), BOOL, false, { layer: "default" }),
    setting(k("ignore.files"), { type: "stringList" }, [], { layer: "default" }),
    setting(k("ignore.patterns"), { type: "patternList" }, [], { layer: "default" }),
    setting(k("scan.min_file_age_seconds"), int(0, Number.MAX_SAFE_INTEGER), null),
    setting(k("scan.modified_before"), { type: "timestamp" }, null),
    setting(k("after_upload.on_success"), TABLE, { action: "none" }, { layer: "default" }),
    setting(k("after_upload.on_failure"), TABLE, { action: "none" }, { layer: "default" }),
    setting(k("remote_path"), STR, f.remote, { layer }),
    setting(k("packaging_policy"), en("upload", "archive"), f.policy, { layer }),
    setting(k("profile"), STR, f.profile, { layer: f.profile ? layer : "default" }),
    setting(k("group_pattern"), { type: "pattern", capture: "group" }, null),
    setting(k("run_pattern"), { type: "pattern", capture: "run" }, null),
    setting(k("rules"), { type: "table" }, f.rules, {
      layer,
      items: f.rules.map((value) => ({ value, layer, editable: true })),
    }),
  ].map((s) => (own ? { ...s, editTarget: "user" as Layer } : s));
}

/** A machine Source of type `s3`. */
export function s3Source(name: string): SettingsView_Serialize["sources"][number] {
  return {
    name,
    own: false,
    removable: true,
    fields: sourceFields(name, false, { type: "s3", directory: null, bucket: "incoming", remote: name, policy: "upload", profile: null, rules: [] }),
  };
}

export function settingsView(): SettingsView_Serialize {
  return {
    machineConfigPath: "/srv/sftpuploader/config.toml",
    machineConfigWritable: true,
    userOverridesPath: "/home/user/.config/sftpuploader/overrides.toml",
    settings: [
      setting("sftp.host", STR, "sftp.example.invalid"),
      setting("sftp.port", int(1, 65535), 22),
      setting("sftp.username", STR, "uploader"),
      setting("sftp.auth_method", en("password", "private_key"), "password", { layer: "default" }),
      setting("sftp.private_key_path", PATH, null),
      setting("sftp.host_key_fingerprint", STR, null),
      setting("sftp.remote_root", STR, "/upload"),
      setting("sftp.key_exchange", en("prefer", "require", "classical"), "prefer", { layer: "default" }),
      setting("upload.max_parallel_uploads", int(1, 4294967295), 3, {
        layer: "env",
        locked: true,
        lockedBy: "SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS",
        editTarget: null,
      }),
      setting("upload.verify_after_upload", en("off", "size", "hash", "read_back"), "size", { layer: "default" }),
      setting("retry.max_attempts", int(1, 4294967295), 3, { layer: "default" }),
      setting("logging.level", LEVELS, "info", { layer: "default" }),
      setting("logging.directory", PATH, null),
      setting("logging.retain_days", int(1, 4294967295), 14, { layer: "default" }),
      setting("logging.console", en("auto", "always", "never"), "auto", { layer: "default" }),
      setting("logging.format", en("text", "json"), "text", { layer: "default" }),
      setting("ui.theme", en("dark", "light", "system"), "dark", { layer: "default" }),
      setting("ui.log_level", LEVELS, "info", { layer: "default" }),
    ],
    sources: [
      {
        name: "scans",
        own: false,
        removable: true,
        fields: sourceFields("scans", false, {
          directory: "/data/scans",
          remote: "scans",
          policy: "archive",
          profile: "cameras",
          rules: [{ kind: "ignore", pattern: "\\.tmp$" }],
        }),
      },
    ],
    problems: [],
    logDir: "/home/user/.local/state/sftpuploader/logs",
    openError: null,
  };
}

export function profiles(): ProfileView_Serialize[] {
  return [
    {
      name: "cameras",
      folder: "machine",
      path: "/srv/sftpuploader/profiles/cameras.toml",
      version: 3,
      sha256: "ab".repeat(32),
      usedBy: ["scans"],
      editable: true,
      error: null,
      profile: {
        name: "cameras",
        groupPattern: "^(?<group>[^/]+)/",
        runPattern: null,
        compressPatterns: ["\\.txt$"],
        largeFileWarnMib: 100,
        rules: [{ kind: "keep", pattern: "\\.xml$", name: null, companion: null }],
        maskPatterns: [],
      },
    },
  ];
}

export function secrets(): SecretView[] {
  return [
    { name: "SFTPUPLOADER_SFTP_PASSWORD", state: "unset", viaEnv: false },
    { name: "SFTPUPLOADER_SFTP_KEY_PASSPHRASE", state: "unset", viaEnv: false },
  ];
}

export function diagnostics(): DiagnosticsPreview {
  return {
    parts: [
      { id: "about", title: "Tool version and platform", content: '{\n  "version": "0.1.0"\n}' },
      { id: "config", title: "Configuration (masked)", content: '{\n  "sftp": { "host": "{host}" }\n}' },
    ],
    omitted: [{ id: "logTail", title: "Recent log lines", reason: "a known identifier was still found after masking" }],
  };
}

const clone = <T,>(v: T): T => JSON.parse(JSON.stringify(v)) as T;

function check(s: SettingView_Serialize, value: Value): Problem_Serialize | null {
  const bad = (message: string): Problem_Serialize => ({ severity: "error", keyPath: s.key, message, suggestion: null, location: null });
  if (value === null) return null;
  if (s.kind.type === "int") {
    if (typeof value !== "number" || !Number.isInteger(value)) return bad("must be a whole number");
    const { min, max } = s.kind;
    if ((min !== null && value < min) || (max !== null && value > max)) return bad(`must be between ${min} and ${max}`);
  }
  if (s.kind.type === "enum" && !s.kind.values.includes(String(value))) return bad(`must be one of ${s.kind.values.join(", ")}`);
  return null;
}

export class SettingsMock {
  view: SettingsView_Serialize = settingsView();
  profiles: ProfileView_Serialize[] = profiles();
  secrets: SecretView[] = secrets();
  preview: DiagnosticsPreview = diagnostics();
  /** The next `save_settings` rejects with this error. */
  saveError: AppError | null = null;
  /** What `test_pattern` answers; by default ok with fixed counts. */
  patternCheck: (pattern: string) => PatternCheck_Serialize = (pattern) =>
    pattern.includes("(?=")
      ? { ok: false, error: "lookaround is not supported by the pattern dialect", suggestion: null, files: 0, matched: 0, captures: null, truncated: false }
      : { ok: true, error: null, suggestion: null, files: 120, matched: 7, captures: null, truncated: false };
  /** What `test_connection` answers; by default a post-quantum connection. */
  connectionTest: ConnectionTest_Serialize = {
    ok: true,
    message: "connected to sftp.example.invalid:22 (key exchange mlkem768x25519-sha256, post-quantum hybrid)",
    presentedHostKey: null,
  };
  /** Secret values the mock received (tests check they never come back). */
  readonly received: Record<string, string> = {};
  exportedTo: string | null = null;

  handle(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "settings_view":
        return clone(this.view);
      case "validate_settings":
        return this.apply(args.edits as SettingsEdit_Deserialize[], false).problems;
      case "save_settings": {
        if (this.saveError) {
          const e = this.saveError;
          this.saveError = null;
          throw e;
        }
        return this.apply(args.edits as SettingsEdit_Deserialize[], true);
      }
      case "test_pattern":
        return this.patternCheck(args.pattern as string);
      case "test_connection":
        return clone(this.connectionTest);
      case "list_profiles":
        return clone(this.profiles);
      case "duplicate_profile": {
        const from = this.profiles.find((p) => p.name === args.name);
        if (!from) throw { code: "notFound", message: "no such profile" } satisfies AppError;
        const name = args.newName as string;
        this.profiles.push({ ...clone(from), name, folder: "user", version: 1, usedBy: [], editable: true, path: `/home/user/.config/sftpuploader/profiles/${name}.toml`, profile: from.profile && { ...from.profile, name } });
        return null;
      }
      case "import_profile": {
        const path = args.path as string;
        if (path.includes("broken")) throw { code: "configError", message: "the packaging profile is invalid:\n  rules: invalid type" } satisfies AppError;
        const name = path.replace(/^.*\//, "").replace(/\.toml$/, "");
        this.profiles.push({ ...clone(this.profiles[0]), name, folder: "user", version: 1, usedBy: [], editable: true });
        return name;
      }
      case "export_profile":
        this.exportedTo = args.path as string;
        return null;
      case "delete_profile":
        this.profiles = this.profiles.filter((p) => !(p.name === args.name && p.folder === (args.folder as ProfileFolder)));
        return null;
      case "list_secrets":
        return clone(this.secrets);
      case "set_secret": {
        const name = args.name as string;
        this.received[name] = args.value as string;
        this.secrets = this.secrets.map((s) => (s.name.toLowerCase().endsWith(name.toLowerCase()) ? { ...s, state: "set" } : s));
        return null;
      }
      case "clear_secret": {
        const name = args.name as string;
        this.secrets = this.secrets.map((s) => (s.name.toLowerCase().endsWith(name.toLowerCase()) ? { ...s, state: "unset" } : s));
        return null;
      }
      case "open_log_folder":
        return null;
      case "diagnostics_preview":
        return clone(this.preview);
      case "export_diagnostics":
        this.exportedTo = args.path as string;
        return null;
      default:
        return NOT_MINE;
    }
  }

  private find(view: SettingsView_Serialize, key: string): SettingView_Serialize | undefined {
    return view.settings.concat(view.sources.flatMap((s) => s.fields)).find((s) => s.key === key);
  }

  /** Applies a batch to a copy; keeps it when saving without errors. */
  private apply(edits: SettingsEdit_Deserialize[], save: boolean): SaveOutcome_Serialize {
    const view = clone(this.view);
    const problems: Problem_Serialize[] = [];
    const written = new Set<Layer>();
    const target: Layer = view.machineConfigWritable ? "machine" : "user";
    const savedProfiles: string[] = [];
    for (const edit of edits) {
      switch (edit.op) {
        case "set":
        case "setForUser": {
          const s = this.find(view, edit.key);
          if (!s) {
            problems.push({ severity: "error", keyPath: edit.key, message: "not a setting", suggestion: null, location: null });
            break;
          }
          if (s.locked) {
            problems.push({ severity: "error", keyPath: edit.key, message: `locked by ${s.lockedBy}`, suggestion: null, location: null });
            break;
          }
          const p = check(s, edit.value);
          if (p) problems.push(p);
          const layer = edit.op === "setForUser" ? "user" : (s.editTarget ?? target);
          if (layer === "user" && s.layer === "machine" && !s.overridden) {
            s.machineValue = s.value;
            s.overridden = true;
          }
          s.value = edit.value;
          s.layer = layer;
          written.add(layer);
          break;
        }
        case "revert": {
          const s = this.find(view, edit.key);
          if (s?.overridden) {
            s.value = s.machineValue;
            s.machineValue = null;
            s.overridden = false;
            s.layer = "machine";
            written.add("user");
          }
          break;
        }
        case "setItems": {
          const s = this.find(view, edit.key);
          if (!s) break;
          const others = (s.items ?? []).filter((i) => i.layer !== edit.layer);
          const mine = edit.items.map((value) => ({ value, layer: edit.layer, editable: true }));
          s.items = edit.layer === "machine" ? [...mine, ...others] : [...others, ...mine];
          s.value = s.items.map((i) => i.value);
          written.add(edit.layer);
          break;
        }
        case "addSource": {
          if (view.sources.some((s) => s.name === edit.name)) {
            problems.push({ severity: "error", keyPath: `source[${edit.name}]`, message: `a Source named \`${edit.name}\` exists`, suggestion: null, location: null });
            break;
          }
          const fields = (edit.fields ?? {}) as Record<string, Value>;
          const own = !view.machineConfigWritable;
          view.sources.push({
            name: edit.name,
            own,
            removable: true,
            fields: sourceFields(edit.name, own, {
              directory: String(fields.directory ?? ""),
              remote: String(fields.remote_path ?? ""),
              policy: String(fields.packaging_policy ?? "upload"),
              profile: (fields.profile as string | undefined) ?? null,
              rules: [],
            }),
          });
          written.add(target);
          break;
        }
        case "removeSource": {
          const s = view.sources.find((x) => x.name === edit.name);
          if (!s?.removable) {
            problems.push({ severity: "error", keyPath: `source[${edit.name}]`, message: "the Machine Config is read-only", suggestion: null, location: null });
            break;
          }
          view.sources = view.sources.filter((x) => x.name !== edit.name);
          written.add(s.own ? "user" : "machine");
          break;
        }
        case "saveProfile":
          savedProfiles.push(edit.profile.name);
          break;
      }
    }
    const saved = problems.length === 0;
    if (save && saved) {
      this.view = view;
      for (const name of savedProfiles) {
        const edit = edits.find((e) => e.op === "saveProfile" && e.profile.name === name) as { profile: ProfileDraft_Deserialize; folder: ProfileFolder };
        const existing = this.profiles.find((p) => p.name === name && p.folder === edit.folder);
        const profile = { ...edit.profile, runPattern: edit.profile.runPattern ?? null, groupPattern: edit.profile.groupPattern ?? null, largeFileWarnMib: edit.profile.largeFileWarnMib ?? null, rules: edit.profile.rules.map((r) => ({ ...r, name: r.name ?? null, companion: r.companion ?? null })) };
        if (existing) {
          existing.version = (existing.version ?? 0) + 1;
          existing.profile = profile;
        } else {
          this.profiles.push({ name, folder: edit.folder, path: `/profiles/${name}.toml`, version: 1, sha256: "cd".repeat(32), usedBy: [], editable: true, error: null, profile });
        }
      }
    }
    return {
      saved,
      problems,
      writtenTo: save && saved ? (["machine", "user"] as Layer[]).filter((l) => written.has(l)) : [],
      profilesSaved: save && saved ? savedProfiles : [],
    };
  }
}
