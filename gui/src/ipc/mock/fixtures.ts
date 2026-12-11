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
  profile: { name: "scanner-profile", version: 3, sha256: "9f2c0d1e" },
  sources: [
    {
      source: "scanner-a",
      policy: "archive",
      files: 18432,
      bytes: 41_200 * MiB,
      shapes: [
        { shape: "{group}/img_#.tif", route: "archive", files: 17900, bytes: 40_100 * MiB, defaultRouted: false },
        { shape: "{group}/index.xml", route: "keep", files: 380, bytes: 12 * MiB, defaultRouted: false },
        { shape: "misc/#.dat", route: "archive", files: 152, bytes: 1_088 * MiB, defaultRouted: true },
      ],
    },
  ],
  warnings: [{ code: "defaultRouted", message: "152 files matched no rule and are archived by the Source's policy" }],
};
