// An in-memory backend behind Tauri's IPC mock (`mockIPC`), typed with the
// generated bindings. Component tests drive it event by event; the browser
// tests and `npm run dev:mock` use its scripted Run. It mirrors the Rust run
// hub: one Run at a time, `active_run` replays the events so far to the new
// Channels and the old ones get nothing more.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import type {
  AppError,
  AppInfo,
  AttachedRun,
  FileOutcome,
  PlanSummary_Serialize,
  ProgressSnapshot_Serialize,
  RunEvent_Serialize,
  RunResult_Serialize,
  StartRun_Deserialize,
  Theme,
  Totals,
  UploadView_Serialize,
} from "../bindings";
import * as fixtures from "./fixtures";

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
  backlog: RunEvent_Serialize[];
  latest: ProgressSnapshot_Serialize;
  outlets: { events: Outlet<RunEvent_Serialize>; progress: Outlet<ProgressSnapshot_Serialize> } | null;
  finished: boolean;
  timer: ReturnType<typeof setTimeout> | null;
}

export interface MockOptions {
  view?: UploadView_Serialize;
  info?: AppInfo;
  plan?: PlanSummary_Serialize | null;
  /** Play a scripted Run on `start_run` (browser tests, dev:mock). */
  scripted?: { tickMs: number; files?: Record<string, string[]>; failing?: string[] };
}

export interface Call {
  cmd: string;
  args: Record<string, unknown>;
}

let nextRun = 1;

export class MockBackend {
  view: UploadView_Serialize;
  info: AppInfo;
  plan: PlanSummary_Serialize | null;
  calls: Call[] = [];
  /** The next `start_run` rejects with this error. */
  startError: AppError | null = null;
  run: MockRun | null = null;
  readonly scripted: MockOptions["scripted"];

  constructor(options: MockOptions = {}) {
    this.view = options.view ?? fixtures.uploadView();
    this.info = options.info ?? { ...fixtures.appInfo };
    this.plan = options.plan === undefined ? null : options.plan;
    this.scripted = options.scripted;
  }

  /** Installs this backend as the Tauri IPC. */
  install(): this {
    mockIPC((cmd, args) => this.handle(cmd, (args ?? {}) as Record<string, unknown>));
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
      case "start_run":
        return this.startRun(args.request as StartRun_Deserialize, args.events as Channelish, args.progress as Channelish);
      case "active_run":
        return this.attach(args.events as Channelish, args.progress as Channelish);
      case "cancel_run":
        return this.cancel(args.runId as string);
      default:
        throw { code: "notFound", message: `the mock has no command ${cmd}` } satisfies AppError;
    }
  }

  private startRun(request: StartRun_Deserialize, events: Channelish, progress: Channelish): string {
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
      backlog: [],
      latest: snapshot(runId, {}),
      outlets: { events: new Outlet(events), progress: new Outlet(progress) },
      finished: false,
      timer: null,
    };
    // Like the engine: events flow after the command has returned.
    setTimeout(() => {
      this.emit({ kind: "started", runId, mode: { kind: request.mode }, at: "2026-12-01T10:00:00Z" });
      if (this.scripted) this.playScript(request);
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
    this.finish({ exitCode: "cancelled" });
    return null;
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
    this.progress({ phase: "finished", source: null, active: [], totalSpeed: null });
    this.emit({ kind: "phase", source: null, phase: "finished" });
    this.emit({
      kind: "finished",
      result: {
        runId: run.runId,
        exitCode: result.exitCode ?? "ok",
        totals: { succeeded: 0, skipped: 0, failed: 0, ...result.totals },
        startedAt: "2026-12-01T10:00:00Z",
        finishedAt: "2026-12-01T10:05:00Z",
      },
    });
    run.finished = true;
  }

  // ---- the scripted Run ----------------------------------------------

  private playScript(request: StartRun_Deserialize) {
    const script = this.scripted!;
    const run = this.run!;
    const names = request.sources ?? this.view.sources.filter((s) => s.enabled).map((s) => s.name);
    const files = (name: string) => script.files?.[name] ?? ["a/001.dat", "a/002.dat", "b/003.dat"];
    const size = 4 * fixtures.MiB;
    const failing = new Set(script.failing ?? []);
    const steps: (() => void)[] = [];
    const totals = { succeeded: 0, skipped: 0, failed: 0 };
    const filesTotal = names.reduce((n, s) => n + files(s).length, 0);
    let filesDone = 0;

    steps.push(() => {
      this.emit({ kind: "phase", source: null, phase: "connecting" });
      this.progress({ phase: "connecting" });
    });
    if (request.mode === "upload") {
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
          } else {
            totals.succeeded += 1;
            this.outcome(name, path, "succeeded", { bytesSent: size });
          }
          this.progress({ filesDone, bytesAcked: filesDone * size, active: [], totalSpeed: null });
        });
      }
      steps.push(() => this.emit({ kind: "toolFile", source: name, name: "manifest.json", outcome: "succeeded", reason: null }));
    }
    steps.push(() => this.finish({ exitCode: totals.failed > 0 ? "someFailed" : "ok", totals }));

    const next = () => {
      const step = steps.shift();
      if (!step || run.finished) return;
      step();
      if (!run.finished) run.timer = setTimeout(next, script.tickMs);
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
