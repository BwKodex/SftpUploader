# Implementation work items

Dependency-ordered, each sized for one ticket. "Proof" names the test tier that shows it is done (tiers in delivery.md: **U** default, **C** container, **S** scale, **UI** UI tests, **M** manual checklist). "Needs" lists work items that must land first.

## Foundation

**W01 Workspace and CI skeleton.** Cargo workspace with the three Rust crates plus `src-tauri`; pinned toolchains; format, clippy, nextest, `cargo deny` jobs; the `container-tests` and `scale-tests` features; CalVer consistency check. Proof: CI green on Linux, macOS arm64, Windows. Needs: none.

**W02 Config model and validation (core).** TOML model, layering, `schema_version`, strict keys, error and warning reporting with key paths, regex dialect checks, environment-name derivation, `--validate-config`. Proof: U (table-driven tests over the settings table). Needs: W01.

**W03 Rule engine and Archive planner (core).** Ignore, Keep (with companions), Archive rules; group and run patterns; Archive identity; naming templates with percent-encoding; legacy `per_directory`; Too Recent per Archive. Proof: U against fixtures; compared with .NET output for upload as-is and legacy Archives. Needs: W02.

**W04 Deterministic zip writer (core).** Stored-only writer, UTF-16 ordinal order, Zip64 rules, data descriptors; pinned-encoder deflate for compress patterns. Proof: U, the 468-byte golden file and the fixture list on all three OS legs. Needs: W01.

**W05 Manifest model and streaming writer (core).** Schema v1 plus the additive fields; schema validation of every produced Manifest; streamed writing. Proof: U (schema and .NET comparison), S (100,000-file Manifest within about 20 MB). Needs: W03, W04.

**W06 Masking engine (core).** Shapes, digit-run masking, profile mask patterns; used by Plan Summary and diagnostics. Proof: U (determinism, no real values leak). Needs: W03.

**W07 Packaging profiles (core and config).** File format, versioning, SHA-256, merge rules, import validation. Proof: U. Needs: W02, W03.

## Engine

**W08 Upload State store (engine).** SQLite schema v1, writer thread and batching, migrations, Run History, Abandoned Run recovery, retention, Archive membership digest. Proof: U plus S (commit counts, per-file memory targets). Needs: W01.

**W09 Run lock and Data Directory.** OS file lock, `--init-data-dir`, `--data-dir`, permissions per OS. Proof: U, M (second account on each OS). Needs: W08.

**W10 Secret Store.** Format, key derivation, machine-ID readers, permissions, `--set-secret` / `--clear-secret` / `--list-secrets`, environment and `_FILE` precedence, redacting types. Proof: U (round trips, wrong-machine and tampering cases), M (per-OS machine ID and permissions). Needs: W01.

**W11 SFTP adapter.** `russh` + `russh-sftp` behind `Remote`: auth (password, ed25519 and RSA keys, legacy PEM), host-key pinning with MD5 and SHA-256, key exchange modes, posix-rename with fallback, recursive mkdir, `write_nowait` with acknowledged-byte progress, streaming hash, write-only mode. Proof: C (the permanent container suite). Needs: W01, W10.

**W12 Sources.** Directory and S3 Sources behind `Source`, scan, change detection, after-upload moves. Proof: U, C (MinIO). Needs: W03, W08.

**W13 Run orchestration.** Engine `start` / `RunHandle`, modes (upload, dry run, scan, retry), verification levels, retry policy, cancel, events and progress channels, Manifest upload, exit codes. Proof: U with fakes and paused time (progress contract), C end to end, S (scale targets). Needs: W05, W08, W09, W11, W12.

**W14 Dry Run and Plan Summary.** Offline run, `--source name=path`, warnings, `--strict`, default-routed bucket, versioned deterministic summary. Proof: U (diff-stable output, masking). Needs: W06, W13.

**W15 Restore.** Core function plus CLI subcommand with hash verification and no-overwrite rule. Proof: U round trip with Archives from W04. Needs: W04, W05.

## Surfaces

**W16 CLI.** All flags (including `--retry-failed <run-id>`) and exit codes (including 70), headless output and status line, `--configure` and `--tui` entry points, `print-scheduler-sample`, `diagnostics`, `restore`. Proof: U (flag parsing, output), a pseudo-terminal test for status-line rules. Needs: W02, W13, W14, W15.

**W17 Logging and diagnostics.** `tracing` setup, per-account locations, rotation, sinks per surface, redaction layer, panic handling, Diagnostics Bundle. Proof: U (redaction, bundle contains no file names or secrets). Needs: W06, W10, W13.

**W18 Terminal UI.** Four pages, key bindings, per-file table, plan view, settings parity including profiles, refusal rules, too-small overlay, symbols and `NO_COLOR`. Proof: UI (TestBackend snapshots, pseudo-terminal refusal). Needs: W13, W14, W16.

**W19 Tauri shell and generated contract.** `src-tauri` with the engine in-process, generated TypeScript types, Channels for events and progress, command set from ui.md. Proof: UI (mocked-IPC tests), launch smoke on each OS. Needs: W13, W14.

**W20 GUI screens.** Upload (checkboxes, uploading-now card, expandable per-file table, plan, rules view), History (retry), Restore, Help, host-key modal, theme and palette. Proof: UI (Vitest, Playwright over mocked IPC). Needs: W19.

**W21 GUI Settings.** Layered settings with single Save, Sources (add, edit, remove own), rule editor with pattern check, profile editor, secrets, logging settings, diagnostics export. Proof: UI. Needs: W07, W17, W19.

## Delivery

**W22 Scheduler samples and docs.** Renamed samples embedded in the binary, `docs/` as the single source, first-launch notes. Proof: M (lint or import each sample per OS). Needs: W16.

**W23 Build and packaging.** zigbuild Linux CLI, native macOS and Windows builds, NSIS, dmg, AppImage and deb, icons from `assets/icon`, ad-hoc macOS signing, licence file, SBOM, checksums. Proof: M (installs on clean machines). Needs: W16, W20.

**W24 Release workflow.** Tag-triggered build, release-time scale and 4 GiB runs, attestations, draft release. Proof: a dry-run tag on a fork or pre-release. Needs: W23, W13.

**W25 Release checklist.** The manual per-OS list from delivery.md as `docs/release-checklist.md`. Proof: M (signed off for the first release). Needs: W24.

## Spikes and verifications (can start early)

**S01 Live SFTP spike.** Superseded by the container suite in W11 for automation, but run once against real write-only and legacy-cipher servers before W11 is accepted. Needs: none.

**S02 Key exchange verification.** Check whether a `kex_done` error aborts before authentication, whether rekeys reuse the restricted list, and what the actual target servers offer. Needs: W11 (can start against a prototype).

**S03 Real-Mac first launch.** Verify the unverified items from the macOS research (the `xattr` recipe, older-macOS behaviour, quarantine propagation from `.dmg` and archives, a quarantined bare CLI in Terminal). Needs: W23 (a first ad-hoc signed build).
