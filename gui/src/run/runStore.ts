// The window's model of one Run, fed by the two Channels: the lossless
// events build the per-file table and the log; the latest progress snapshot
// drives the uploading-now card. Mutable inside, with a version number that
// React subscribes to; listeners are told at most every `flushMs`.
import type {
  FileOutcome,
  Phase,
  ProgressSnapshot,
  RunEvent,
  RunMode,
  RunResult,
} from "../ipc/bindings";
import { describeEvent } from "./describe";

export interface FileRow {
  source: string;
  path: string;
  outcome: FileOutcome;
  reason: string | null;
  /** Set when the row is an Archive. */
  archive: { members: number; bytes: number } | null;
}

export interface HostKeyAsk {
  host: string;
  port: number;
  sha256: string;
  md5: string;
}

export interface SourceGroup {
  name: string;
  scanned: { files: number; bytes: number } | null;
  /** Rows in arrival order. */
  rows: FileRow[];
  counts: Record<FileOutcome, number>;
}

const MAX_LOG_LINES = 2000;

const emptyCounts = (): Record<FileOutcome, number> => ({
  pending: 0,
  hashing: 0,
  uploading: 0,
  verifying: 0,
  succeeded: 0,
  failed: 0,
  skipped: 0,
  ignored: 0,
});

export const isFinal = (o: FileOutcome) => o === "succeeded" || o === "failed" || o === "skipped" || o === "ignored";

export class RunStore {
  runId: string | null = null;
  mode: RunMode | null = null;
  result: RunResult | null = null;
  progress: ProgressSnapshot | null = null;
  phase: Phase = "starting";
  kex: { algorithm: string; postQuantum: boolean } | null = null;
  /** The unpinned host key the Run waits on, until it is answered. */
  hostKey: HostKeyAsk | null = null;
  log: string[] = [];
  private groupsByName = new Map<string, SourceGroup & { index: Map<string, FileRow> }>();
  private archives = new Map<string, { members: number; bytes: number }>();
  /** Bumped when listeners are told, so React sees one value per flush. */
  private version = 0;
  private listeners = new Set<() => void>();
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(private readonly flushMs = 50) {}

  get finished(): boolean {
    return this.result !== null;
  }

  get groups(): SourceGroup[] {
    return [...this.groupsByName.values()];
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getVersion = () => this.version;

  private changed() {
    if (this.timer !== null) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.version += 1;
      this.listeners.forEach((l) => l());
    }, this.flushMs);
  }

  private group(name: string) {
    let g = this.groupsByName.get(name);
    if (!g) {
      g = { name, scanned: null, rows: [], counts: emptyCounts(), index: new Map() };
      this.groupsByName.set(name, g);
    }
    return g;
  }

  applyEvent(event: RunEvent) {
    switch (event.kind) {
      case "started":
        this.runId = event.runId;
        this.mode = event.mode;
        break;
      case "phase":
        this.phase = event.phase;
        if (event.source) this.group(event.source);
        break;
      case "scanned":
        this.group(event.source).scanned = { files: event.files, bytes: event.bytes };
        break;
      case "archiveBuilt": {
        const info = { members: event.members, bytes: event.bytes };
        this.archives.set(`${event.source}\u0000${event.path}`, info);
        const row = this.group(event.source).index.get(event.path);
        if (row) row.archive = info;
        break;
      }
      case "fileOutcome": {
        const g = this.group(event.source);
        let row = g.index.get(event.path);
        if (!row) {
          row = {
            source: event.source,
            path: event.path,
            outcome: event.outcome,
            reason: null,
            archive: this.archives.get(`${event.source}\u0000${event.path}`) ?? null,
          };
          g.index.set(event.path, row);
          g.rows.push(row);
        } else {
          g.counts[row.outcome] -= 1;
        }
        row.outcome = event.outcome;
        row.reason = event.reason ?? null;
        g.counts[row.outcome] += 1;
        break;
      }
      case "hostKeyPrompt":
        this.hostKey = { host: event.host, port: event.port, sha256: event.sha256, md5: event.md5 };
        break;
      case "hostKeyDecided":
        this.hostKey = null;
        break;
      case "kexNegotiated":
        this.kex = { algorithm: event.algorithm, postQuantum: event.postQuantum };
        break;
      case "finished":
        this.result = event.result;
        this.hostKey = null;
        this.phase = "finished";
        break;
      default:
        break;
    }
    const line = describeEvent(event);
    if (line !== null) {
      this.log.push(line);
      if (this.log.length > MAX_LOG_LINES) this.log.splice(0, this.log.length - MAX_LOG_LINES);
    }
    this.changed();
  }

  applyProgress(snapshot: ProgressSnapshot) {
    this.progress = snapshot;
    this.changed();
  }

  dispose() {
    if (this.timer !== null) clearTimeout(this.timer);
    this.listeners.clear();
  }
}
