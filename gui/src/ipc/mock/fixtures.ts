// Synthetic data for the mock backend: generic names only.
import type {
  AppInfo,
  PlanSummary_Serialize,
  RestoreEvent_Serialize,
  RestoreReport_Serialize,
  RunFileRow_Serialize,
  RunSummary_Serialize,
  SourceView_Serialize,
  UploadView_Serialize,
} from "../bindings";

export const MiB = 1024 * 1024;

export function source(name: string, patch: Partial<SourceView_Serialize> = {}): SourceView_Serialize {
  return {
    name,
    enabled: true,
    kind: "directory",
    policy: "upload",
    remotePath: `/upload/${name}`,
    profile: null,
    rules: [],
    ignorePatterns: [],
    groupPattern: null,
    runPattern: null,
    ...patch,
  };
}

export function uploadView(patch: Partial<UploadView_Serialize> = {}): UploadView_Serialize {
  return {
    sources: [
      source("scanner-a", {
        policy: "archive",
        rules: [
          { kind: "ignore", pattern: "(^|/)Thumbs\\.db$", name: null, companion: null },
          { kind: "keep", pattern: "\\.xml$", name: null, companion: null },
          { kind: "archive", pattern: "\\.tif$", name: "images", companion: null },
        ],
        groupPattern: "^(?<group>[^/]+)/",
      }),
      source("scanner-b"),
      source("exports", { enabled: false }),
    ],
    destination: "sftp.example.invalid:22",
    problems: [],
    dataDir: "/srv/sftpuploader",
    dataDirReady: true,
    ...patch,
  };
}

export const appInfo: AppInfo = {
  version: "2026.12.0",
  theme: "dark",
  releasesUrl: "https://github.com/BwKodex/SftpUploader/releases",
};

export const planSummary: PlanSummary_Serialize = {
  summaryVersion: 1,
  toolVersion: "2026.12.0",
  generatedAt: "2026-12-11T10:00:00Z",
  sources: [
    {
      source: "scanner-a",
      policy: "archive",
      profile: { name: "scanner-profile", version: 3, sha256: "9f2c0d1e".repeat(8) },
      files: 18432,
      bytes: 41_200 * MiB,
      ignored: { files: 0 },
      kept: { files: 380, bytes: 12 * MiB },
      rules: [{ rule: "images", archives: 120, files: 17900, bytes: 40_100 * MiB }],
      archiveSets: [
        {
          rule: "images",
          shape: "{run}/{group}.zip",
          archives: 120,
          files: 17900,
          bytes: 40_100 * MiB,
          largestArchiveBytes: 900 * MiB,
        },
        {
          rule: null,
          shape: "{run}/_run.zip",
          archives: 4,
          files: 152,
          bytes: 1_088 * MiB,
          largestArchiveBytes: 400 * MiB,
        },
      ],
      defaultRouted: {
        files: 152,
        bytes: 1_088 * MiB,
        routedTo: "archive",
        shapes: [{ shape: "misc/#.dat", files: 152, bytes: 1_088 * MiB }],
      },
    },
  ],
  warnings: [
    {
      kind: "largeFiles",
      source: "scanner-a",
      thresholdMib: 100,
      files: 2,
      largestBytes: 250 * MiB,
      shapes: [{ shape: "{run}/{group}/img_#.tif", files: 2, bytes: 450 * MiB }],
    },
  ],
};

/** Run ids of the History fixtures. */
export const RUN = {
  failed: "11111111-1111-4111-8111-000000000003",
  scheduler: "11111111-1111-4111-8111-000000000002",
  running: "11111111-1111-4111-8111-000000000004",
  ok: "11111111-1111-4111-8111-000000000001",
};

export function runSummary(runId: string, patch: Partial<RunSummary_Serialize> = {}): RunSummary_Serialize {
  return {
    runId,
    mode: "upload",
    retryOf: null,
    startedBy: "operator",
    machine: "workstation-1",
    startedAt: "2026-12-10T09:00:00Z",
    finishedAt: "2026-12-10T09:20:00Z",
    state: "finished",
    exitCode: "ok",
    totals: { succeeded: 120, skipped: 4000, failed: 0 },
    ...patch,
  };
}

/** The Run History, newest first: this account's Runs and another's. */
export function runs(): RunSummary_Serialize[] {
  return [
    runSummary(RUN.running, {
      startedBy: "scheduler-account",
      machine: "server-1",
      startedAt: "2026-12-11T03:00:00Z",
      finishedAt: null,
      state: "running",
      exitCode: null,
      totals: { succeeded: 10, skipped: 0, failed: 0 },
    }),
    runSummary(RUN.failed, {
      startedAt: "2026-12-10T15:00:00Z",
      finishedAt: "2026-12-10T15:30:00Z",
      exitCode: "someFailed",
      totals: { succeeded: 40, skipped: 100, failed: 2 },
    }),
    runSummary(RUN.scheduler, {
      startedBy: "scheduler-account",
      machine: "server-1",
      startedAt: "2026-12-10T03:00:00Z",
      state: "abandoned",
      exitCode: null,
      totals: { succeeded: 5, skipped: 0, failed: 0 },
    }),
    runSummary(RUN.ok),
  ];
}

export function runFiles(): Record<string, RunFileRow_Serialize[]> {
  return {
    [RUN.failed]: [
      { source: "scanner-a", path: "g1/img_0001.tif", outcome: "succeeded", reason: null, bytesSent: 8 * MiB },
      { source: "scanner-a", path: "g1/img_0002.tif", outcome: "failed", reason: "upload failed: permission denied", bytesSent: null },
      { source: "scanner-b", path: "run-7/_run.zip", outcome: "failed", reason: "connection lost", bytesSent: null },
    ],
    [RUN.ok]: [{ source: "scanner-b", path: "a/001.dat", outcome: "succeeded", reason: null, bytesSent: 4 * MiB }],
  };
}

/** A restore: the Manifest, two files restored and one failure. */
export function restoreEvents(dryRun: boolean): RestoreEvent_Serialize[] {
  const ok = dryRun ? "verified" : "restored";
  return [
    { kind: "manifestChosen", manifest: "/backup/manifest.json", source: "scanner-a", generatedAt: "2026-12-10T15:30:00Z", complete: false },
    { kind: "item", path: "g1/img_0001.tif", archive: "g1.zip", status: ok, reason: null },
    { kind: "item", path: "g1/notes.xml", archive: null, status: ok, reason: null },
    { kind: "item", path: "g2/img_0007.tif", archive: "g2.zip", status: "failed", reason: "SHA-256 mismatch" },
  ];
}

export function restoreReport(dryRun: boolean): RestoreReport_Serialize {
  return {
    manifest: "/backup/manifest.json",
    restored: dryRun ? 0 : 2,
    alreadyPresent: 0,
    verified: dryRun ? 2 : 0,
    failed: 1,
    exitCode: "someFailed",
    error: null,
  };
}
