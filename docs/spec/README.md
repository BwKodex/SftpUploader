# SftpUploader: handoff spec for the Rust + Tauri rewrite

Status: draft for review. Produced from the wayfinder map (issue "Map: Rust + Tauri rewrite of SftpUploader") and its closed tickets. Vocabulary is `GLOSSARY.md` at the repository root; terms in **bold** or Capitalised are defined there.

## What this is

A specification, detailed enough to split into implementation tickets, for a rewrite of the existing .NET SFTP upload tool as **SftpUploader**: a Rust core and engine, a headless/terminal binary, and a Tauri (React + TypeScript) desktop app. It adds a packaging model (per-group Archives, keep-as-is files, masked dry-run output) on top of full behavioural parity. Planning only: nothing here is built yet.

## Reading order

| File | Contents |
|---|---|
| [parity-and-cli.md](parity-and-cli.md) | The .NET tool as behaviour oracle, CLI flags and exit codes, the full settings table |
| [packaging.md](packaging.md) | Packaging policy, rules, grouping, Archive naming and bytes, compression, Dry Run and Plan Summary, Manifest additions, restore |
| [state-secrets-config.md](state-secrets-config.md) | Upload State, run lock, Data Directory, Secret Store, configuration layering and validation, packaging profiles |
| [sftp-and-security.md](sftp-and-security.md) | SFTP stack, key exchange policy, host keys, behaviours to port |
| [ui.md](ui.md) | Engine API for UIs, GUI screens and IPC contract, terminal UI scope and keys |
| [delivery.md](delivery.md) | Naming, logging and diagnostics, test strategy and CI, build, signing and release |
| [work-items.md](work-items.md) | Dependency-ordered implementation work items with acceptance criteria |
| [risks-and-adrs.md](risks-and-adrs.md) | Open risks and owed spikes, ADR candidates |

## Scope in one page

- **Three surfaces, one core:** Tauri GUI, headless CLI, ratatui terminal UI, all thin consumers of one engine.
- **Behaviour oracle:** the .NET tool. Stored-only Archives must be byte-identical to its output. The Manifest stays schema v1 (additive only). Config, Upload State and Secret Store are a **clean break** (no migration of .NET files).
- **Destination:** SFTP only. S3 remains a Source (never a destination).
- **Platforms:** GUI on Windows x64, macOS arm64, Linux x64; CLI/TUI single binary on linux-x64, linux-arm64, macos-arm64, windows-x64. No macOS Intel.
- **Scheduling** is by the OS scheduler running the headless CLI (no daemon).

## Architecture summary

Four crates:

- `sftpuploader-core`: pure logic, no network or database. Rule matching, Archive planner, the deterministic zip writer, Manifest model and streaming writer, hashing, config model and validation, masking (Plan Summary, diagnostics).
- `sftpuploader-engine`: async orchestration and real adapters. SFTP (`russh` + `russh-sftp`), Directory and S3 Sources, Upload State (`rusqlite`, bundled), Secret Store, run lock.
- `sftpuploader-cli`: the single `sftpuploader` binary: headless runs, `--tui`, `--configure`, subcommands.
- the Tauri app (`src-tauri` + React/TypeScript).

Rules: Tokio throughout; SQLite writes go through one dedicated writer thread; the GUI runs the engine in-process (no daemon) and takes the run lock itself; traits only at four seams (`Remote`, `Source`, `Clock`, `SecretProvider`); Rust is the source of truth for shared types and TypeScript types are generated (tauri-specta).

## Cross-ticket clarifications (contradictions found and how this spec resolves them)

1. **Sources and Destination are editable by every user.** The configuration ticket first said "Machine Config only"; its amendments (from the GUI prototype review) reverse that. This spec follows the amendments: edits go to Machine Config when writable, otherwise to the user's own overrides, per field, revertible. A read-only Machine Config does not make a setting Locked; only environment variables and flags do.
2. **Log level.** The configuration ticket called "log level" GUI-only. The .NET tool has two: `Logging:Level` (all surfaces) and `Ui:LogLevel` (log pane only). This spec keeps both: `logging.level` (general, per user or machine) and `ui.log_level` (GUI log pane only). Both are editable in the UI (logging ticket).
3. **macOS Intel.** The test ticket mentioned cross-building macOS Intel and Linux arm64 untested. The release ticket dropped macOS Intel entirely. This spec follows the release ticket: only linux-arm64 is cross-built and untested.
4. **Nightly CI.** The test ticket's nightly scale/4 GiB/GUI-build jobs are not scheduled for now; they run only for a release (as amended in that ticket).
5. **Dry Run is offline** (Plan Summary ticket) yet the GUI prototype raised a host-key modal on the first run of any kind. The modal belongs only to Runs that connect; a Dry Run never connects.
6. **Secret environment variable names.** The Secret Store ticket left the names to the naming ticket, which derives ordinary settings mechanically from the key path (`SFTPUPLOADER_<SECTION>__<KEY>`) but names secrets explicitly (`SFTPUPLOADER_SFTP_PASSWORD`, ...). The GUI prototype's mock text `SFTPUPLOADER_RETRY_MAX_ATTEMPTS` was wrong and is superseded by `SFTPUPLOADER_RETRY__MAX_ATTEMPTS`.
7. **CLI retry of failed files.** Retry exists in the GUI and terminal UI (a Run with `retryOf`). No ticket decided a CLI flag; the user confirmed `--retry-failed <run-id>` while the spec was reviewed (see parity-and-cli.md).

## Out of scope

An S3 or other non-SFTP destination; migration of .NET config, state or secrets; anything downstream of the upload; restoring directly from the server; auto-update; telemetry.

## Provenance

Every decision links back to a closed ticket on the issue tracker; the research and prototype artefacts are on pushed branches (`research/sftp-crate`, `research/macos-signing`, `research/pq-kex`, `prototype/gui-screens`, `design/app-icon`). The zip byte contract is kept on a local-only branch because its source is private; the fixtures derived from it (synthetic only) are what the repository will carry.
