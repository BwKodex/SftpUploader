// An in-memory backend behind Tauri's IPC mock (`mockIPC`), typed with the
// generated bindings. Component tests drive it event by event; the browser
// tests and `npm run dev:mock` use its scripted Run. It mirrors the Rust run
// hub: one Run at a time, `active_run` replays the events so far to the new
// Channels and the old ones get nothing more. It also answers History,
// Restore, the host-key prompt and the dialog and opener plugins.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import type {
  AppError,
  AppInfo,
  AttachedRun,
  FileOutcome,
  PlanSummary_Serialize,
  ProgressSnapshot_Serialize,
  RestoreEvent_Serialize,
  RestoreReport_Serialize,
  RestoreRequest,
  RunEvent_Serialize,
  RunFileRow_Serialize,
  RunMode,
  RunResult_Serialize,
  RunSummary_Serialize,
  StartRun_Deserialize,
  Theme,
  Totals,
  UploadView_Serialize,
} from "../bindings";
import * as fixtures from "./fixtures";
import { NOT_MINE, SettingsMock } from "./settingsMock";

type Channelish = { id: number };

interface Internals {
  runCallback(id: number, data: unknown): void;
}

function internals(): Internals {
  return (window as unknown as { __TAURI_INTERNALS__: Internals }).__TAURI_INTERNALS__;
}

/** One end of a Channel the front end handed to a command. */
class Outlet<T> {
  private index = 0;
  constructor(private readonly channel: Channelish) {}
  send(message: T) {
    internals().runCallback(this.channel.id, { index: this.index++, message });
  }
}

interface MockRun {
  runId: string;
  mode: RunMode;
  backlog: RunEvent_Serialize[];
  latest: ProgressSnapshot_Serialize;
  outlets: { events: Outlet<RunEvent_Serialize>; progress: Outlet<ProgressSnapshot_Serialize> } | null;
  finished: boolean;
  timer: ReturnType<typeof setTimeout> | null;
  /** The scripted Run waits for a host-key answer. */
  resume: (() => void) | null;
}

export interface MockOptions {
  view?: UploadView_Serialize;
  info?: AppInfo;
  plan?: PlanSummary_Serialize | null;
  runs?: RunSummary_Serialize[];
  runFiles?: Record<string, RunFileRow_Serialize[]>;
  /** Play a scripted Run on `start_run` (browser tests, dev:mock). */
  scripted?: { tickMs: number; files?: Record<string, string[]>; failing?: string[]; askHostKey?: boolean };
}

export interface Call {
  cmd: string;
  args: Record<string, unknown>;
}

const HOST_KEY = {
  host: "sftp.example.invalid",
  port: 22,
  sha256: "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU",
  md5: "MD5:d4:1d:8c:d9:8f:00:b2:04:e9:80:09:98:ec:f8:42:7e",
};

let nextRun = 1;

export class MockBackend {
  view: UploadView_Serialize;
  info: AppInfo;
  plan: PlanSummary_Serialize | null;
  runs: RunSummary_Serialize[];
  runFiles: Record<string, RunFileRow_Serialize[]>;
  /** What `list_file_progress` answers per Run (files uploading now). */
  fileProgress: Record<string, RunFileRow_Serialize[]> = {};
  calls: Call[] = [];
  /** The next `start_run` (or `retry_failed`) rejects with this error. */
  startError: AppError | null = null;
  /** `list_runs` rejects with this error. */
  historyError: AppError | null = null;
  /** What the folder and save pickers return (null: the user cancelled). */
  dialog: { open: string | null; save: string | null } = { open: null, save: null };
  /** What `restore` streams and returns; by default the fixtures. */
  restoreResult: ((request: RestoreRequest) => { events: RestoreEvent_Serialize[]; report: RestoreReport_Serialize }) | null = null;
  /** A host-key question is waiting for `confirm_host_key`. */
  hostKeyPending = false;
  /** The Settings commands (#47). */
  settings = new SettingsMock();
  run: MockRun | null = null;
  readonly scripted: MockOptions["scripted"];

  constructor(options: MockOptions = {}) {
    this.view = options.view ?? fixtures.uploadView();
    this.info = options.info ?? { ...fixtures.appInfo };
    this.plan = options.plan === undefined ? null : options.plan;
    this.runs = options.runs ?? fixtures.runs();
    this.runFiles = options.runFiles ?? fixtures.runFiles();
    this.scripted = options.scripted;
  }

  /** Installs this backend as the Tauri IPC. */
  install(): this {
    mockIPC((cmd, args) => this.handle(cmd, (args ?? {}) as Record<string, unknown>), { shouldMockEvents: true });
    return this;
  }

  uninstall() {
    if (this.run?.timer) clearTimeout(this.run.timer);
    clearMocks();
  }

  callsOf(cmd: string): Call[] {
    return this.calls.filter((c) => c.cmd === cmd);
  }

  private async handle(cmd: string, args: Record<string, unknown>): Promise<unknown> {
    this.calls.push({ cmd, args });
    switch (cmd) {
      case "app_info":
        return this.info;
      case "app_ready":
        return null;
      case "upload_view":
        return this.view;
      case "latest_plan_summary":
        return this.plan;
      case "set_theme":
        this.info = { ...this.info, theme: args.theme as Theme };
        return null;
      case "start_run": {
        const request = args.request as StartRun_Deserialize;
        return this.startRun({ kind: request.mode }, request.sources ?? null, args.events as Channelish, args.progress as Channelish);
      }
      case "retry_failed":
        return this.startRun({ kind: "retry", retryOf: args.runId as string }, null, args.events as Channelish, args.progress as Channelish);
      case "active_run":
        return this.attach(args.events as Channelish, args.progress as Channelish);
      case "cancel_run":
        return this.cancel(args.runId as string);
      case "confirm_host_key":
        return this.confirmHostKey(args.runId as string, args.accept as boolean);
      case "list_runs":
        if (this.historyError) throw this.historyError;
        return this.runs;
      case "list_run_files": {
        const files = this.runFiles[args.runId as string] ?? (this.runs.some((r) => r.runId === args.runId) ? [] : null);
        if (!files) throw { code: "notFound", message: `no Run ${String(args.runId)} in the Run History` } satisfies AppError;
        return files;
      }
      case "list_file_progress":
        return this.fileProgress[args.runId as string] ?? [];
      case "request_cancel":
        return this.runs.some((r) => r.runId === args.runId && r.state === "running");
      case "export_plan_summary":
        if (!this.plan) throw { code: "notFound", message: "no Plan Summary yet: start a Dry Run first" } satisfies AppError;
        return null;
      case "restore":
        return this.restore(args.request as RestoreRequest, args.events as Channelish);
      case "plugin:dialog|open":
        return this.dialog.open;
      case "plugin:dialog|save":
        return this.dialog.save;
      case "open_releases_page":
        return null;
      default: {
        const answer = this.settings.handle(cmd, args);
        if (answer !== NOT_MINE) return answer;
        throw { code: "notFound", message: `the mock has no command ${cmd}` } satisfies AppError;
      }
    }
  }

  private startRun(mode: RunMode, sources: string[] | null, events: Channelish, progress: Channelish): string {
    if (this.startError) {
      const error = this.startError;
      this.startError = null;
      throw error;
    }
    if (this.run && !this.run.finished) {
      throw { code: "runActive", message: "a Run is already going" } satisfies AppError;
    }
    const runId = `00000000-0000-4000-8000-${String(nextRun++).padStart(12, "0")}`;
    this.run = {
      runId,
      mode,
      backlog: [],
      latest: snapshot(runId, {}),
      outlets: { events: new Outlet(events), progress: new Outlet(progress) },
      finished: false,
      timer: null,
      resume: null,
    };
    // Like the engine: events flow after the command has returned.
    setTimeout(() => {
      this.emit({ kind: "started", runId, mode, at: "2026-12-01T10:00:00Z" });
      if (this.scripted) this.playScript(mode, sources);
    }, 0);
    return runId;
  }

  private attach(events: Channelish, progress: Channelish): AttachedRun | null {
    const run = this.run;
    if (!run) return null;
    const outlets = { events: new Outlet<RunEvent_Serialize>(events), progress: new Outlet<ProgressSnapshot_Serialize>(progress) };
    run.backlog.forEach((e) => outlets.events.send(e));
    outlets.progress.send(run.latest);
    run.outlets = outlets;
    return { runId: run.runId, finished: run.finished };
  }

  private cancel(runId: string): null {
    if (!this.run || this.run.runId !== runId || this.run.finished) {
      throw { code: "notFound", message: `no active Run ${runId}` } satisfies AppError;
    }
    if (this.run.timer) clearTimeout(this.run.timer);
    this.hostKeyPending = false;
    this.finish({ exitCode: "cancelled" });
    return null;
  }

  private confirmHostKey(runId: string, accept: boolean): null {
    if (!this.hostKeyPending || this.run?.runId !== runId) {
      throw { code: "notFound", message: `Run ${runId} is not waiting for a host-key answer` } satisfies AppError;
    }
    this.hostKeyPending = false;
    // Like the hub: answered after the command returned.
    setTimeout(() => {
      this.emit({ kind: "hostKeyDecided", accepted: accept });
      if (!accept) {
        this.emit({ kind: "warning", source: null, message: `cannot connect: the host key ${HOST_KEY.sha256} of ${HOST_KEY.host} was rejected` });
        if (this.run?.timer) clearTimeout(this.run.timer);
        this.finish({ exitCode: "connectFailed" });
      } else {
        const resume = this.run?.resume;
        if (this.run) this.run.resume = null;
        resume?.();
      }
    }, 0);
    return null;
  }

  private restore(request: RestoreRequest, events: Channelish): RestoreReport_Serialize {
    const outlet = new Outlet<RestoreEvent_Serialize>(events);
    const result = this.restoreResult?.(request) ?? {
      events: fixtures.restoreEvents(request.dryRun),
      report: fixtures.restoreReport(request.dryRun),
    };
    result.events.forEach((e) => outlet.send(e));
    return result.report;
  }

  // ---- test controls -------------------------------------------------

  get runId(): string {
    if (!this.run) throw new Error("no Run started");
    return this.run.runId;
  }

  emit(event: RunEvent_Serialize) {
    const run = this.run;
    if (!run) throw new Error("no Run started");
    run.backlog.push(event);
    run.outlets?.events.send(event);
  }

  /** The Run meets an unpinned host key and waits for `confirm_host_key`. */
  askHostKey() {
    this.hostKeyPending = true;
    this.emit({ kind: "hostKeyPrompt", ...HOST_KEY });
  }

  progress(patch: Partial<ProgressSnapshot_Serialize>) {
    const run = this.run;
    if (!run) throw new Error("no Run started");
    run.latest = { ...run.latest, ...patch };
    run.outlets?.progress.send(run.latest);
  }

  outcome(source: string, path: string, outcome: FileOutcome, extra: { reason?: string; bytesSent?: number } = {}) {
    this.emit({
      kind: "fileOutcome",
      source,
      path,
      outcome,
      reason: extra.reason ?? null,
      bytesSent: extra.bytesSent ?? null,
      uploadTime: outcome === "succeeded" ? { secs: 1, nanos: 0 } : null,
    });
  }

  finish(result: Partial<Omit<RunResult_Serialize, "totals">> & { totals?: Partial<Totals> } = {}) {
    const run = this.run;
    if (!run) throw new Error("no Run started");
    const totals = { succeeded: 0, skipped: 0, failed: 0, ...result.totals };
    const exitCode = result.exitCode ?? "ok";
    this.progress({ phase: "finished", source: null, active: [], totalSpeed: null });
    this.emit({ kind: "phase", source: null, phase: "finished" });
    this.emit({
      kind: "finished",
      result: {
        runId: run.runId,
        exitCode,
        totals,
        startedAt: "2026-12-01T10:00:00Z",
        finishedAt: "2026-12-01T10:05:00Z",
      },
    });
    run.finished = true;
    // Like the engine: Runs that upload are recorded in the Run History.
    if (run.mode.kind !== "dryRun") {
      this.runs = [
        fixtures.runSummary(run.runId, {
          mode: run.mode.kind,
          retryOf: run.mode.kind === "retry" ? run.mode.retryOf : null,
          startedAt: "2026-12-11T10:00:00Z",
          finishedAt: "2026-12-11T10:05:00Z",
          exitCode,
          totals,
        }),
        ...this.runs,
      ];
    }
  }

  // ---- the scripted Run ----------------------------------------------

  private playScript(mode: RunMode, sources: string[] | null) {
    const script = this.scripted!;
    const run = this.run!;
    const failed = mode.kind === "retry" ? (this.runFiles[mode.retryOf] ?? []).filter((f) => f.outcome === "failed") : null;
    const names = failed
      ? [...new Set(failed.map((f) => f.source))]
      : (sources ?? this.view.sources.filter((s) => s.enabled).map((s) => s.name));
    const files = (name: string) =>
      failed ? failed.filter((f) => f.source === name).map((f) => f.path) : (script.files?.[name] ?? ["a/001.dat", "a/002.dat", "b/003.dat"]);
    const size = 4 * fixtures.MiB;
    // A retry succeeds: the failure was transient.
    const failing = new Set(failed ? [] : (script.failing ?? []));
    const steps: (() => void)[] = [];
    const totals = { succeeded: 0, skipped: 0, failed: 0 };
    const filesTotal = names.reduce((n, s) => n + files(s).length, 0);
    const rows: RunFileRow_Serialize[] = [];
    let filesDone = 0;

    steps.push(() => {
      this.emit({ kind: "phase", source: null, phase: "connecting" });
      this.progress({ phase: "connecting" });
    });
    if (mode.kind !== "dryRun") {
      if (script.askHostKey) {
        steps.push(() => {
          // Pauses the script until the window answers.
          run.resume = () => {
            run.timer = setTimeout(next, script.tickMs);
          };
          this.askHostKey();
        });
      }
      steps.push(() => this.emit({ kind: "kexNegotiated", algorithm: "mlkem768x25519-sha256", postQuantum: true }));
    }
    for (const name of names) {
      const list = files(name);
      steps.push(() => {
        this.emit({ kind: "phase", source: name, phase: "scanning" });
        this.emit({ kind: "scanned", source: name, files: list.length, bytes: list.length * size });
        this.emit({ kind: "phase", source: name, phase: "uploading" });
        this.progress({ phase: "uploading", source: name, filesTotal, bytesTotal: filesTotal * size });
      });
      for (const path of list) {
        steps.push(() => {
          this.outcome(name, path, "uploading");
          this.progress({ active: [{ source: name, path, bytesAcked: size / 2, bytesTotal: size, speed: 8 * fixtures.MiB }], totalSpeed: 8 * fixtures.MiB });
        });
        steps.push(() => {
          filesDone += 1;
          if (failing.has(path)) {
            totals.failed += 1;
            this.outcome(name, path, "failed", { reason: "permission denied" });
            rows.push({ source: name, path, outcome: "failed", reason: "permission denied", bytesSent: null });
          } else {
            totals.succeeded += 1;
            this.outcome(name, path, "succeeded", { bytesSent: size });
            rows.push({ source: name, path, outcome: "succeeded", reason: null, bytesSent: size });
          }
          this.progress({ filesDone, bytesAcked: filesDone * size, active: [], totalSpeed: null });
        });
      }
      steps.push(() => this.emit({ kind: "toolFile", source: name, name: "manifest.json", outcome: "succeeded", reason: null }));
    }
    steps.push(() => {
      this.runFiles[run.runId] = rows;
      this.finish({ exitCode: totals.failed > 0 ? "someFailed" : "ok", totals });
    });

    const next = () => {
      const step = steps.shift();
      if (!step || run.finished) return;
      step();
      if (!run.finished && !run.resume) run.timer = setTimeout(next, script.tickMs);
    };
    run.timer = setTimeout(next, script.tickMs);
  }
}

function snapshot(runId: string, patch: Partial<ProgressSnapshot_Serialize>): ProgressSnapshot_Serialize {
  return {
    runId,
    phase: "starting",
    source: null,
    filesDone: 0,
    filesTotal: 0,
    bytesAcked: 0,
    bytesTotal: 0,
    active: [],
    totalSpeed: null,
    ...patch,
  };
}

export function installMockBackend(options: MockOptions = {}): MockBackend {
  return new MockBackend(options).install();
}
