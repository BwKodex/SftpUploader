// PROTOTYPE - the proposed Tauri IPC contract. In the real app these types are
// generated from Rust (tauri-specta); here they are hand-written to react to.
//
// Shape of the contract:
//   Commands  = request/response (invoke)
//   Channels  = per-run streams handed to start_run: `events` (lossless, coarse)
//               and `progress` (lossy snapshot ~4 Hz, latest-wins)
//   No global push events except `run-state-changed` (so a reloaded window can re-attach).

export type RunId = string;
export type SourceName = string;

// ---------- Run lifecycle ----------
export type RunMode = "upload" | "dryRun";
export interface RunRequest {
  mode: RunMode;
  sources: SourceName[] | "all";   // GUI: checkboxes in the Sources list; applies to Upload and Dry Run
  sourcePathOverrides?: Record<SourceName, string>; // Dry Run only
  strict?: boolean;                                   // Dry Run: warnings fail
  retryOf?: RunId;                                    // retry: only files that failed in that Run (same Sources)
}
export type RunOutcome = "ok" | "someFailed" | "cancelled" | "connectFailed" | "lockHeld" | "configError";
export const EXIT_CODE: Record<RunOutcome, number> = { ok: 0, someFailed: 1, configError: 2, connectFailed: 3, lockHeld: 4, cancelled: 130 };

export type Phase = "connecting" | "scanning" | "planning" | "uploading" | "verifying" | "manifest" | "finishing";

// Lossless, coarse. Everything the History/Report needs; never one event per byte.
export type RunEvent =
  | { kind: "started"; runId: RunId; mode: RunMode; at: string }
  | { kind: "hostKeyPrompt"; fingerprintSha256: string; fingerprintMd5: string; known: boolean }
  | { kind: "kexNegotiated"; algorithm: string; postQuantum: boolean }
  | { kind: "phase"; source: SourceName; phase: Phase }
  | { kind: "scanned"; source: SourceName; files: number; bytes: number }
  | { kind: "archiveBuilt"; source: SourceName; archive: string; members: number; bytes: number }
  | { kind: "fileDone"; source: SourceName; path: string; status: "uploaded" | "skipped" | "failed" | "tooRecent"; bytes: number; error?: string }
  | { kind: "warning"; code: string; message: string }
  | { kind: "planReady"; summary: PlanSummary }          // Dry Run only
  | { kind: "finished"; outcome: RunOutcome; totals: Totals };

// One row of the per-file progress table (Upload view, expandable per Source / Archive).
export interface FileProgress { source: SourceName; path: string; archive?: string; status: "queued" | "uploading" | "uploaded" | "skipped" | "failed" | "tooRecent"; bytesDone: number; bytesTotal: number; error?: string }

// Lossy, latest-wins. Drives the "uploading now" card and the run strip.
export interface ProgressSnapshot {
  runId: RunId;
  phase: Phase;
  source: SourceName | null;
  filesDone: number; filesTotal: number;
  bytesDone: number; bytesTotal: number;
  bytesPerSec: number; etaSec: number | null;
  failed: number;
  active: { name: string; bytesDone: number; bytesTotal: number; inArchive?: string }[]; // up to concurrency
}
export interface Totals { uploaded: number; skipped: number; failed: number; tooRecent: number; bytes: number; durationSec: number }

// ---------- History (local, from Upload State) ----------
export interface RunSummary { runId: RunId; startedAt: string; mode: RunMode; outcome: RunOutcome | "abandoned"; totals: Totals; sources: SourceName[]; trigger: "gui" | "cli" | "scheduler" }
export interface FileRow { source: SourceName; path: string; status: "uploaded" | "skipped" | "failed" | "tooRecent"; bytes: number; archive?: string; error?: string }
export interface Page<T> { items: T[]; total: number; cursor: string | null }

// ---------- Plan Summary (masked, exportable) ----------
export interface PlanSummary {
  planSummaryVersion: 1;
  profile: { name: string; version: number; sha256: string } | null;
  sources: { source: SourceName; policy: "upload" | "archive"; files: number; bytes: number;
    shapes: { shape: string; files: number; bytes: number; route: "upload" | "keep" | "archive" | "ignore"; defaultRouted: boolean }[] }[];
  warnings: { code: "largeFile" | "defaultRouted" | "tooRecent" | "other"; shape?: string; message: string }[];
}

// ---------- Config (Machine Config + User Overrides, layered) ----------
export type Layer = "default" | "machine" | "user" | "env" | "flag";
// locked = only env/flag-supplied values. A Machine Config value is NOT locked when the account cannot write the file:
// saving it stores a per-user override (layer "user") that shadows machineValue; revert = drop the override.
export interface SettingView { key: string; value: unknown; layer: Layer; locked: boolean; lockedReason?: string; machineValue?: unknown }
export interface ConfigView {
  schemaVersion: number; machineConfigPath: string; machineConfigWritable: boolean; userOverridesPath: string;
  settings: SettingView[];                 // flat, key = TOML path e.g. "upload.concurrency"
  sources: SourceView[]; destination: SettingView[];
}
// Rules are regexes (Rust `regex` dialect: linear time, named groups; NO lookaround or backreferences) on the Source-relative path.
// Precedence is fixed: Ignore > Keep > Archive > policy default. Lists concatenate: machine rules, then the user's own (origin "user").
export interface Rule { id: string; kind: "ignore" | "keep" | "archive"; pattern: string; origin: "machine" | "user"; name?: string /* archive: rule name for {rule} */; companion?: string /* keep: data-file path template, e.g. "{dir}/IMG_*.tif" */ }
export interface SourceView { name: SourceName; directory: string; remotePath: string; policy: "upload" | "archive"; profile: string | null; overriddenFields: string[]; origin: "machine" | "user"; rules: Rule[]; groupPattern: string; runPattern: string }
// Packaging profile: an importable, versioned, patterns-only TOML file shared by Sources. Merging: profile lists first, then the Source's own;
// scalars set on the Source override. The profile's SHA-256 is recorded in the Manifest `packaging` object. Never holds real identifiers.
export interface Profile { name: string; version: number; path: string; sha256: string; origin: "machine" | "user"; rules: Rule[]; groupPattern: string; runPattern: string;
  maskPatterns: string[]; compressPatterns: string[]; largeFileWarnMiB: number; usedBy: SourceName[] }
export interface Problem { severity: "error" | "warning"; keyPath: string; message: string; suggestion?: string }
export interface ValidationReport { ok: boolean; problems: Problem[] }

// ---------- Environment ----------
export interface DataDirStatus { path: string; initialised: boolean; writable: boolean; lockHeldByOther: boolean; schemaVersion: number }
export interface ConnectionTest { reachable: boolean; hostKeySha256: string; hostKeyKnown: boolean; kex: string; postQuantum: boolean; auth: "ok" | "failed" | "untested"; writeProbe: "ok" | "failed" | "skipped" }
export interface RestoreRequest { from: string; to: string; dryRun: boolean }
export interface RestoreResult { files: number; verified: number; wouldOverwriteDifferent: string[]; written: number }

// ---------- The commands (all async, all `Result<T, AppError>` in Rust) ----------
export interface AppError { code: "configError" | "lockHeld" | "dataDirMissing" | "locked" | "notFound" | "io"; message: string }
export interface Channel<T> { onmessage: (m: T) => void }

export interface Commands {
  // run
  start_run(req: RunRequest, events: Channel<RunEvent>, progress: Channel<ProgressSnapshot>): Promise<RunId>;
  retry_failed(runId: RunId, events: Channel<RunEvent>, progress: Channel<ProgressSnapshot>): Promise<RunId>; // History button; = start_run with retryOf
  cancel_run(runId: RunId): Promise<void>;
  confirm_host_key(runId: RunId, accept: boolean): Promise<void>;   // answers a hostKeyPrompt event
  active_run(): Promise<{ runId: RunId; latest: ProgressSnapshot } | null>; // re-attach after window reload
  // per-file table: live rows for the active Run (poll ~1 Hz while expanded) or stored rows for a finished one
  list_file_progress(runId: RunId, filter: { source?: SourceName; status?: FileProgress["status"]; text?: string }, cursor?: string): Promise<Page<FileProgress>>;
  // history
  list_runs(cursor?: string): Promise<Page<RunSummary>>;
  list_run_files(runId: RunId, filter: { status?: FileRow["status"]; text?: string }, cursor?: string): Promise<Page<FileRow>>;
  export_plan_summary(runId: RunId, path: string): Promise<void>;
  // plan: the latest Plan Summary (from a Dry Run) is fetched for the Upload view's Plan section
  latest_plan_summary(): Promise<{ runId: RunId; summary: PlanSummary } | null>;
  // config
  get_config(): Promise<ConfigView>;
  validate_config(): Promise<ValidationReport>;
  // Sources and Destination too: `target` "auto" writes Machine Config when the account can, otherwise the user's overrides file
  save_config(patch: Record<string, unknown>, target: "auto"): Promise<ValidationReport & { writtenTo: "machine" | "user" }>;
  // live pattern check for the rule editor: dialect errors + how many files of the last scan it matches (never returns file names)
  test_pattern(source: SourceName, pattern: string): Promise<{ ok: boolean; error?: string; matches: number; scanned: number; hasGroup: boolean }>;
  // profiles (the one Save button calls save_profile for each edited profile; version bumps and sha256 is recomputed on save)
  list_profiles(): Promise<Profile[]>;
  save_profile(p: Omit<Profile, "version" | "sha256" | "usedBy">): Promise<ValidationReport & { version: number; sha256: string }>;
  duplicate_profile(name: string, newName: string): Promise<Profile>;      // how a user "edits" a read-only machine profile: copy to their own
  import_profile(path: string): Promise<Profile & { problems: Problem[] }>; // validates schema + dialect before accepting
  export_profile(name: string, path: string): Promise<void>;
  delete_profile(name: string): Promise<void>;                              // user profiles only, and not while a Source uses it
  revert_override(key: string): Promise<void>;
  add_source(src: { name: SourceName; directory: string; remotePath: string; policy: "upload" | "archive"; profile: string | null }): Promise<ValidationReport & { writtenTo: "machine" | "user" }>; // name clash with a machine Source is rejected
  remove_source(name: SourceName): Promise<void>; // user-origin Sources only; machine Sources cannot be removed by a user
  // secrets (names only ever leave the backend)
  list_secrets(): Promise<{ name: string; set: boolean; viaEnv: boolean }[]>;
  set_secret(name: string, value: string): Promise<void>;
  clear_secret(name: string): Promise<void>;
  // environment / misc
  data_dir_status(): Promise<DataDirStatus>;
  test_connection(): Promise<ConnectionTest>;
  restore(req: RestoreRequest, events: Channel<{ file: string; ok: boolean; note?: string }>): Promise<RestoreResult>;
  about(): Promise<{ version: string; build: string; dataDir: string; logPath: string }>;
}
