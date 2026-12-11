# UIs: engine API, GUI, terminal UI

## Engine API (all three surfaces)

`Engine::start(RunRequest) -> RunHandle` with:

- `events()`: lossless, ordered, coarse (File Outcomes, phases, warnings, archives built, finish).
- `progress()`: lossy latest snapshot about 4 Hz (acknowledged bytes, per-file and total Upload Speed).
- `cancel()`, `join() -> RunResult` (includes the exit code).

Dry Run, Scan and Retry are modes of `RunRequest` (retry carries `retryOf`). The GUI runs the engine in-process and takes the run lock itself. History reads the shared Upload State read-only to show Runs started by other processes.

## GUI (Tauri 2 + React + TypeScript)

Reference prototype: branch `prototype/gui-screens`, folder `prototype/gui` (throwaway; the contract lives in `src/contract.ts`).

Layout: a sidebar app (Upload, History, Restore, Settings, Help), dark theme by default (background sRGB 0.098/0.101/0.106, `#191a1b`; amber primary `#f5a02a`, blue accent `#46a6ff`), light option, saved as `ui.theme`.

- **Upload:** Source checkboxes (selection applies to Upload now and Dry Run), the uploading-now card, a per-file progress table (one row per Source and Archive, expandable to files; failed-only filter; expand and collapse all), an inline "View plan" toggle showing the Plan Summary, a read-only rules view per Source, the log. There is no separate Plan Summary page.
- **History:** Run list (including other users' and the scheduler's), per-file local Report, "Retry N failed" on upload Runs with failures (a new Run limited to those files).
- **Settings:** one Save button and Discard for the whole edit; the backend validates the merged result before writing. Destination, Sources (add, edit, remove own), rule editor with live pattern check, packaging profile editor, Secrets (names and set/unset only, write-only values), logging settings, Open log folder, Export diagnostics. Tooltips explain the packaging policy and rule kinds.
- **Restore:** a local-only screen with a dry-run option.
- **Host-key prompt:** a modal on the first connection of a Run that connects.
- **Icon:** amber glass upload arrow and tray on the dark background (`assets/icon/` on branch `design/app-icon`), converted at build time with `tauri icon`.

### IPC contract (from `contract.ts`)

- Run: `start_run(req, events, progress)` (two Channels), `cancel_run`, `retry_failed`, `confirm_host_key`, `active_run` (re-attach after a window reload).
- History: `list_runs`, `list_run_files`, `list_file_progress` (the files a running Run, of any process, is uploading now; polled about 1 Hz only while that Run's Report is open), `latest_plan_summary`, `export_plan_summary`.
- Config: `settings_view` (flat settings with layer, locked flag and machine value), `validate_settings(edits)`, `save_settings(edits)` returning where it wrote, `test_pattern` (match counts only, never file names). Reverting an override, adding and removing a Source and saving a profile are edits in that one batch (`revert`, `addSource`, `removeSource`, `saveProfile`), so Save and Discard cover them and the backend validates them together; there are no separate `revert_override`, `add_source`, `remove_source` or `save_profile` commands.
- Profiles: `list_profiles`, `duplicate_profile`, `import_profile`, `export_profile`, `delete_profile` (saving is the `saveProfile` edit above).
- Secrets: `list_secrets`, `set_secret`, `clear_secret` (values never leave the backend).
- Environment: `test_connection` (Settings, Destination: one connection to the saved Destination; reports the key exchange, or the reason and the host key to pin), `restore`, `app_info`, plus diagnostics export. The Data Directory status is part of `upload_view` (`dataDir`, `dataDirReady`), which the first screen shows; there is no separate `data_dir_status`.

Types are generated from Rust (tauri-specta); the hand-written `contract.ts` is a sketch to be superseded.

## Terminal UI (ratatui)

- Same four pages as .NET (Upload, History, Settings, Help) behind a tab bar. `--tui` opens Upload; `--configure` opens Settings. Settings is at full parity with the GUI (Destination, Secrets, Sources including the user's own, rules and group/run patterns with the pattern check, packaging profiles page, Upload, Manifest, Data Directory, Reports and logs). The Appearance page is dropped.
- Keys: all .NET bindings kept: F9 to F12 tabs, Ctrl+Q quit (asks about a running Run or unsaved Settings); Upload `R` run, `D` dry run, `S` scan, `X` cancel, `T` retry failed, `1`-`4` file filters, Space include/exclude a Source, `L` log, End follow; History `1`-`3` filters, `F` failed only, `R` retry, `X` cancel (request, for another user's Run), `J`/`C` export, `F5`; Settings Ctrl+S, Ctrl+R, F4 issues, F5 check connection, Ctrl+PgUp/PgDn. New: `P` view and `E` export the Plan Summary; Enter or arrows expand a Source or Archive row; `?` shows the help text a GUI tooltip would show.
- Requirements: minimum 80x24; refuses to start (exit 2, clear message) when stdin or stdout is redirected, the size cannot be read, or the terminal is too small; a too-small overlay pauses input if it shrinks while running.
- Platforms: Linux, macOS, modern Windows consoles (Windows 10 1809+, Windows Terminal), not the legacy console host.
- Absent by design: the theme setting, the Restore screen (use `sftpuploader restore`), native file pickers and drag and drop (path fields with completion instead), tooltips (Help topics and `?`).
- Symbols and colour: every outcome has a symbol and a colour (`✓ ✗ ⊘ …`), `NO_COLOR` honoured, ASCII symbols when the terminal is not UTF-8, colour never the only carrier of meaning.
- The terminal UI never writes to stdout or stderr (it owns the terminal); it logs to file and its log pane.
