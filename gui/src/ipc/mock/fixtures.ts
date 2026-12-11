// Synthetic data for the mock backend: generic names only.
import type {
  AppInfo,
  PlanSummary_Serialize,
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

export const appInfo: AppInfo = { version: "2026.12.0", theme: "dark" };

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
