// PROTOTYPE mock backend: in-memory, timers instead of an engine. Implements enough of Commands.
import { useSyncExternalStore } from "react";
import type * as C from "./contract";

const MiB = 1024 * 1024;
const SOURCES = ["scanner-a", "scanner-b", "exports"];

export const hostKey = { trusted: false };
export type Theme = "dark" | "light";
export const profilesInit: C.Profile[] = [{ name: "scanner-profile", version: 3, path: "profiles/scanner.toml", sha256: "9f2c…e1", origin: "machine", usedBy: ["scanner-a", "scanner-b"], groupPattern: "", runPattern: "", maskPatterns: ["^(?<m>[A-Z]{2}\\d+)/"], compressPatterns: ["\\.(xml|csv)$"], largeFileWarnMiB: 100,
  rules: [{ id: "p1", kind: "ignore", pattern: "(^|/)Thumbs\\.db$", origin: "machine" }, { id: "p2", kind: "archive", pattern: "\\.(tif|tiff)$", origin: "machine", name: "images" }] }];
export interface Store {
  profiles: C.Profile[];
  theme: Theme;
  run: { id: string; mode: C.RunMode; log: string[]; progress: C.ProgressSnapshot | null; outcome: C.RunOutcome | null;
    hostPrompt: C.RunEvent | null; plan: C.PlanSummary | null; warnings: string[] } | null;
  history: C.RunSummary[];
  config: C.ConfigView;
  secrets: { name: string; set: boolean; viaEnv: boolean }[];
  problems: C.Problem[];
  dataDir: C.DataDirStatus;
}

export const plan: C.PlanSummary = {
  planSummaryVersion: 1, profile: { name: "scanner-profile", version: 3, sha256: "9f2c…e1" },
  sources: [
    { source: "scanner-a", policy: "archive", files: 18432, bytes: 41_200 * MiB, shapes: [
      { shape: "<group>/img_#.tif", files: 17900, bytes: 40_100 * MiB, route: "archive", defaultRouted: false },
      { shape: "<group>/index.xml", files: 380, bytes: 12 * MiB, route: "keep", defaultRouted: false },
      { shape: "misc/#.dat", files: 152, bytes: 1_088 * MiB, route: "upload", defaultRouted: true } ] },
    { source: "exports", policy: "upload", files: 40, bytes: 900 * MiB, shapes: [
      { shape: "report_#.csv", files: 39, bytes: 100 * MiB, route: "upload", defaultRouted: false },
      { shape: "dump.bin", files: 1, bytes: 800 * MiB, route: "upload", defaultRouted: false } ] } ],
  warnings: [
    { code: "largeFile", shape: "dump.bin", message: "1 file ≥ 100 MiB (800 MiB) in a Source with policy upload" },
    { code: "defaultRouted", shape: "misc/#.dat", message: "152 files matched no rule and were routed by default" } ],
};

const lock = (key: string, value: unknown, layer: C.Layer, locked = false, why?: string): C.SettingView => ({ key, value, layer, locked, lockedReason: why, machineValue: layer === "machine" ? value : undefined });

let store: Store = {
  profiles: profilesInit,
  theme: "dark",
  run: null,
  history: [
    { runId: "r-0412", startedAt: "2026-12-10 02:00", mode: "upload", outcome: "ok", totals: { uploaded: 18612, skipped: 0, failed: 0, tooRecent: 12, bytes: 42_000 * MiB, durationSec: 2710 }, sources: SOURCES, trigger: "scheduler" },
    { runId: "r-0411", startedAt: "2026-12-09 02:00", mode: "upload", outcome: "someFailed", totals: { uploaded: 9100, skipped: 3, failed: 4, tooRecent: 0, bytes: 18_000 * MiB, durationSec: 1500 }, sources: ["scanner-a"], trigger: "scheduler" },
    { runId: "r-0410", startedAt: "2026-12-08 14:31", mode: "dryRun", outcome: "ok", totals: { uploaded: 0, skipped: 0, failed: 0, tooRecent: 0, bytes: 0, durationSec: 41 }, sources: SOURCES, trigger: "gui" },
    { runId: "r-0409", startedAt: "2026-12-08 02:00", mode: "upload", outcome: "abandoned", totals: { uploaded: 120, skipped: 0, failed: 0, tooRecent: 0, bytes: 900 * MiB, durationSec: 80 }, sources: ["exports"], trigger: "scheduler" },
  ],
  config: {
    schemaVersion: 1, machineConfigPath: "/var/lib/sftpuploader/config.toml", machineConfigWritable: false, userOverridesPath: "~/.config/sftpuploader/overrides.toml",
    settings: [
      lock("sftp.key_exchange", "prefer", "machine"),
      lock("upload.concurrency", 4, "default"), lock("upload.verification", "size", "machine"),
      lock("retry.max_attempts", 5, "env", true, "Set by SFTPUPLOADER_RETRY_MAX_ATTEMPTS"),
      lock("scan.min_file_age_seconds", 60, "default"), lock("report.format", "csv", "user"),
      lock("ui.theme", "system", "user"), lock("logging.level", "info", "user"), lock("logging.retain_days", 14, "user"), lock("logging.format", "text", "user"), lock("logging.directory", "~/.local/state/sftpuploader/logs", "user"), lock("logging.console", "auto", "user"), lock("ui.log_level", "info", "user") ],
    sources: [
      { name: "scanner-a", directory: "/data/scanner-a", remotePath: "/in/a", policy: "archive", profile: "scanner-profile", overriddenFields: [], origin: "machine", groupPattern: "^(?<group>\\d{4})/", runPattern: "^(?<run>\\d{4}-\\d{2}-\\d{2})/", rules: [
        { id: "m1", kind: "ignore", pattern: "\\.(tmp|part)$", origin: "machine" },
        { id: "m2", kind: "keep", pattern: "(^|/)index\\.xml$", origin: "machine", companion: "{dir}/IMG_*.tif" },
        { id: "m3", kind: "archive", pattern: "\\.tif$", origin: "machine", name: "images" } ] },
      { name: "scanner-b", directory: "/data/scanner-b", remotePath: "/in/b", policy: "archive", profile: "scanner-profile", overriddenFields: [], origin: "machine", rules: [], groupPattern: "", runPattern: "" },
      { name: "exports", directory: "/data/exports", remotePath: "/in/exports", policy: "upload", profile: null, overriddenFields: [], origin: "machine", rules: [], groupPattern: "", runPattern: "" } ],
    destination: [ lock("sftp.host", "sftp.example.org", "machine"), lock("sftp.port", 22, "machine"), lock("sftp.user", "uploader", "machine"), lock("sftp.auth", "password", "machine") ],
  },
  secrets: [ { name: "SFTP_PASSWORD", set: true, viaEnv: false }, { name: "SFTP_KEY_PASSPHRASE", set: false, viaEnv: false } ],
  problems: [ { severity: "warning", keyPath: "source[2].profile", message: "No packaging profile: every file is uploaded as-is", suggestion: "Fine if intended (policy = upload)" } ],
  dataDir: { path: "/var/lib/sftpuploader", initialised: true, writable: true, lockHeldByOther: false, schemaVersion: 1 },
};

const subs = new Set<() => void>();
const emit = () => { store = { ...store }; subs.forEach((f) => f()); };
export const useStore = <T,>(sel: (s: Store) => T): T => useSyncExternalStore((f) => { subs.add(f); return () => subs.delete(f); }, () => sel(store));
export const getStore = () => store;

let timer: number | undefined;
const note = (line: string) => { if (store.run) store.run.log = [...store.run.log.slice(-200), line]; };

const SAMPLE: { source: string; archive?: string; path: string; size: number }[] = [
  ...[1,2,3,4,5,6,7,8].map((i) => ({ source: "scanner-a", archive: "2026-12-11/batch-0042.zip", path: `0042/IMG_${100+i}.tif`, size: 10 * MiB })),
  { source: "scanner-a", path: "0042/index.xml", size: 12_000 },
  ...[1,2,3,4,5,6].map((i) => ({ source: "scanner-b", archive: "2026-12-11/batch-0043.zip", path: `0043/IMG_${200+i}.tif`, size: 11 * MiB })),
  { source: "exports", path: "report_77.csv", size: 3 * MiB }, { source: "exports", path: "dump.bin", size: 800 * MiB } ];
export function fileRows(p: C.ProgressSnapshot | null, finished: boolean): C.FileProgress[] {
  const frac = !p ? 0 : p.bytesTotal ? p.bytesDone / p.bytesTotal : 0; const n = SAMPLE.length; const cur = frac * n;
  return SAMPLE.map((f, i) => {
    const failed = (i === 5 || i === 11) && cur > i + 1;
    const status: C.FileProgress["status"] = failed ? "failed" : cur >= i + 1 || finished ? "uploaded" : cur > i ? "uploading" : "queued";
    const done = status === "uploaded" ? f.size : status === "uploading" ? f.size * (cur - i) : 0;
    return { ...f, bytesDone: done, bytesTotal: f.size, status, error: failed ? "timeout after 5 attempts" : undefined };
  });
}
export const mock = {
  retry(runId: string) { this.start({ mode: "upload", sources: "all", retryOf: runId }); },
  start(req: C.RunRequest) {
    if (store.run && !store.run.outcome) return;
    const id = `r-${Math.floor(Math.random() * 9000 + 1000)}`;
    const names = ["IMG_00412.tif", "IMG_00413.tif", "index.xml", "report_77.csv", "dump.bin"];
    const needPrompt = !hostKey.trusted;
    store.run = { id, mode: req.mode, log: [`started ${req.mode}${req.retryOf ? ` (retry of ${req.retryOf}: failed files only)` : ""}`, "kex: mlkem768x25519-sha256 (post-quantum)"], progress: null, outcome: null, hostPrompt: needPrompt ? ({ kind: "hostKeyPrompt", fingerprintSha256: "SHA256:q3Vx…9kLw", fingerprintMd5: "3a:9c:…:e1", known: false } as C.RunEvent) : null, plan: null, warnings: [] };
    const phases: C.Phase[] = ["connecting", "scanning", "planning", "uploading", "verifying", "manifest", "finishing"];
    let t = 0; const total = 18_472, bytesTotal = 42_100 * MiB;
    emit();
    clearInterval(timer);
    timer = window.setInterval(() => {
      const run = store.run; if (!run) return;
      if (run.hostPrompt) return;
      t += 1;
      const ph = req.mode === "dryRun" ? phases[Math.min(2, Math.floor(t / 6))] : phases[Math.min(6, Math.floor(t / 14))];
      const upl = ph === "uploading" || ph === "verifying" || ph === "manifest" || ph === "finishing";
      const frac = Math.min(1, Math.max(0, (t - 42) / 56));
      const done = upl ? Math.floor(total * frac) : 0;
      run.progress = { runId: id, phase: ph, source: SOURCES[Math.min(2, Math.floor(frac * 3))], filesDone: done, filesTotal: total,
        bytesDone: Math.floor(bytesTotal * frac), bytesTotal, bytesPerSec: upl ? 38 * MiB + (t % 5) * MiB : 0, etaSec: upl ? Math.round((1 - frac) * 2300) : null,
        failed: frac > 0.5 ? 2 : 0,
        active: upl && frac < 1 ? names.slice(0, 3 + (t % 3)).map((n, i) => ({ name: n, bytesDone: ((t * (i + 3) * 3) % 100) * MiB / 10, bytesTotal: (i === 4 ? 800 : 10) * MiB, inArchive: n.endsWith("tif") ? "2026-12-11/batch-0042.zip" : undefined })) : [] };
      if (t % 10 === 0) note(`${ph}…`);
      if (frac > 0.5 && t % 17 === 0) note("fileDone failed: scanner-b/0042/IMG_77.tif (timeout) — will retry next run");
      const finish = req.mode === "dryRun" ? t >= 24 : t >= 104;
      if (finish) {
        clearInterval(timer);
        run.outcome = req.mode === "dryRun" ? "ok" : "someFailed";
        if (req.mode === "dryRun") { run.plan = plan; run.warnings = plan.warnings.map((w) => w.message); }
        run.progress = { ...run.progress!, phase: "finishing", active: [], etaSec: 0 };
        store.history = [{ runId: id, startedAt: "2026-12-11 (now)", mode: req.mode, outcome: run.outcome, totals: { uploaded: req.mode === "dryRun" ? 0 : total - 2, skipped: 0, failed: req.mode === "dryRun" ? 0 : 2, tooRecent: 12, bytes: req.mode === "dryRun" ? 0 : bytesTotal, durationSec: t }, sources: SOURCES, trigger: "gui" }, ...store.history];
        note(`finished: ${run.outcome} (exit ${({ ok: 0, someFailed: 1 } as Record<string, number>)[run.outcome]})`);
      }
      emit();
    }, 250);
  },
  answerHostKey(ok: boolean) { if (!store.run) return; if (ok) { hostKey.trusted = true; store.run.hostPrompt = null; note("host key accepted and saved"); } else { clearInterval(timer); store.run.hostPrompt = null; store.run.outcome = "connectFailed"; note("host key rejected (exit 3)"); } emit(); },
  cancel() { clearInterval(timer); if (store.run && !store.run.outcome) { store.run.outcome = "cancelled"; note("cancelled (exit 130)"); emit(); } },
  setTheme(t: Theme) { store.theme = t; emit(); },
  dismiss() { if (store.run?.outcome) { store.run = null; emit(); } },
  setSecret(name: string, set: boolean) { store.secrets = store.secrets.map((s) => (s.name === name ? { ...s, set } : s)); emit(); },
  saveSettings(draft: Record<string, unknown>) {
    const ap = (s: C.SettingView) => (!s.locked && s.key in draft ? { ...s, value: draft[s.key], layer: "user" as C.Layer } : s);
    store.config = { ...store.config, settings: store.config.settings.map(ap), destination: store.config.destination.map(ap),
      sources: store.config.sources.map((s) => { const sd = s as unknown as Record<string, unknown>; for (const k of ["rules", "groupPattern", "runPattern", "profile"]) if (`source.${s.name}.${k}` in draft) sd[k] = draft[`source.${s.name}.${k}`]; const f = ["directory", "remotePath"].filter((k) => `source.${s.name}.${k}` in draft); const o = { ...s, overriddenFields: [...new Set([...s.overriddenFields, ...f])] }; f.forEach((k) => ((o as unknown as Record<string, unknown>)[k] = draft[`source.${s.name}.${k}`])); return o; }) }; emit(); },
  testPattern(pattern: string): { ok: boolean; error?: string; matches: number; hasGroup: boolean } {
    if (/\(\?<?[=!]/.test(pattern)) return { ok: false, error: "lookahead/lookbehind is not supported (Rust regex dialect); rewrite without it", matches: 0, hasGroup: false };
    if (/\\[1-9]/.test(pattern)) return { ok: false, error: "backreferences are not supported (Rust regex dialect)", matches: 0, hasGroup: false };
    try { const re = new RegExp(pattern, "i"); const paths = SAMPLE.map((f) => f.path); return { ok: true, matches: Math.round(paths.filter((p) => re.test(p)).length / paths.length * 18432), hasGroup: /\(\?<\w+>/.test(pattern) }; }
    catch (e) { return { ok: false, error: String((e as Error).message), matches: 0, hasGroup: false }; } },
  saveProfile(name: string, d: Record<string, unknown>) {
    store.profiles = store.profiles.map((p) => { if (p.name !== name) return p; const g = (k: string, dv: unknown) => (`profile.${name}.${k}` in d ? d[`profile.${name}.${k}`] : dv);
      return { ...p, rules: g("rules", p.rules) as C.Rule[], groupPattern: g("groupPattern", p.groupPattern) as string, runPattern: g("runPattern", p.runPattern) as string,
        maskPatterns: g("maskPatterns", p.maskPatterns) as string[], compressPatterns: g("compressPatterns", p.compressPatterns) as string[], largeFileWarnMiB: Number(g("largeFileWarnMiB", p.largeFileWarnMiB)),
        version: p.version + 1, sha256: Math.random().toString(16).slice(2, 6) + "…" + Math.random().toString(16).slice(2, 4) }; }); emit(); },
  duplicateProfile(name: string) { const p = store.profiles.find((x) => x.name === name); if (!p) return; let n = `${name}-mine`, i = 2; while (store.profiles.some((x) => x.name === n)) n = `${name}-mine${i++}`;
    store.profiles = [...store.profiles, { ...p, name: n, version: 1, origin: "user", path: `~/.config/sftpuploader/profiles/${n}.toml`, usedBy: [], rules: p.rules.map((r) => ({ ...r, id: "d" + r.id, origin: "user" as const })) }]; emit(); return n; },
  newProfile() { let n = "new-profile", i = 2; while (store.profiles.some((x) => x.name === n)) n = `new-profile-${i++}`;
    store.profiles = [...store.profiles, { name: n, version: 1, origin: "user", path: `~/.config/sftpuploader/profiles/${n}.toml`, sha256: "—", usedBy: [], rules: [], groupPattern: "", runPattern: "", maskPatterns: [], compressPatterns: [], largeFileWarnMiB: 100 }]; emit(); return n; },
  deleteProfile(name: string) { store.profiles = store.profiles.filter((p) => !(p.name === name && p.origin === "user" && p.usedBy.length === 0)); emit(); },
  addSource(s: { name: string; directory: string; remotePath: string; policy: "upload" | "archive" }) {
    if (!s.name || store.config.sources.some((x) => x.name === s.name)) return false;
    store.config = { ...store.config, sources: [...store.config.sources, { ...s, profile: null, overriddenFields: [], origin: store.config.machineConfigWritable ? "machine" : "user", rules: [], groupPattern: "", runPattern: "" }] }; emit(); return true; },
  removeSource(name: string) { store.config = { ...store.config, sources: store.config.sources.filter((x) => !(x.name === name && x.origin === "user")) }; emit(); },
  revert(key: string) {
    const rv = (s: C.SettingView) => (s.key === key && s.machineValue !== undefined ? { ...s, value: s.machineValue, layer: "machine" as C.Layer } : s);
    store.config = { ...store.config, destination: store.config.destination.map(rv), settings: store.config.settings.map(rv) }; emit(); },
  setSetting(key: string, value: unknown) { store.config = { ...store.config, settings: store.config.settings.map((s) => (s.key === key && !s.locked ? { ...s, value, layer: "user" } : s)) }; emit(); },
  files(runId: string): C.FileRow[] { void runId; return [
    { source: "scanner-b", path: "0042/IMG_77.tif", status: "failed", bytes: 11 * MiB, error: "timeout after 5 attempts" },
    { source: "scanner-a", path: "0007/IMG_9.tif", status: "failed", bytes: 10 * MiB, error: "remote: permission denied" },
    { source: "scanner-a", path: "0007/index.xml", status: "uploaded", bytes: 12_000 },
    { source: "exports", path: "dump.bin", status: "tooRecent", bytes: 800 * MiB },
    { source: "exports", path: "report_77.csv", status: "uploaded", bytes: 3 * MiB, archive: undefined } ]; },
};
