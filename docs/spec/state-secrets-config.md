# Upload State, Secret Store, configuration

All three are a clean break from the .NET files; nothing is migrated.

## Upload State and Data Directory

- One SQLite file in WAL mode (`rusqlite`, bundled SQLite, no system library). Run History lives in the same database. Schema version in `PRAGMA user_version`; forward-only migrations starting at 1; a database newer than the tool knows is refused.
- Writes go through one dedicated writer thread on a channel: `BEGIN IMMEDIATE`, `busy_timeout` 30 s, `synchronous=NORMAL`, short-lived read connections. Batches commit at 200 rows or 250 ms, and always before the Manifest is written and at Run end.
- **Run lock:** an OS-level exclusive lock on a lock file in the Data Directory (released by the OS on exit, never stale). One Run at a time per Data Directory, machine-wide. The lock file holds pid, user and since as text for diagnostics. A second Run exits 4; the GUI shows the holder where readable.
- **Data Directory:** `--init-data-dir` stays an administrator step that creates a shared directory (group-owned, group-writable, setgid on Linux and macOS; an ACL for local users on Windows) so a second account can use the `-wal` and `-shm` files. Defaults: `/var/lib/sftpuploader`, `/Users/Shared/SftpUploader`, `%ProgramData%\SftpUploader`. `--data-dir` lets an account use a directory it owns. Installers never create it; the GUI's first screen shows the command when it is missing.
- **Abandoned Runs:** a heartbeat while a Run is active (15 s heartbeat, 60 s staleness, 180 days Run History retention: the .NET values). A new Run holding the lock marks stale Runs Abandoned, resets their in-flight files, removes their Staging Area and best-effort cleans leftover `.part` files (a write-only account may be unable to delete them). Per-file state is not pruned.
- **Identity and change detection:** file key = (Destination host:port, Remote Path, Source, relative path). Archives are keyed by relative path and store a digest of their member list (paths, sizes, hashes), so a changed or added member re-uploads that one Archive. Plain-file change detection stays size plus modified time with hashing, as in .NET. Losing state costs a re-upload, never correctness.
- **Scale targets (non-regression):** 100,000 files per Source comfortable; fewer than 1 commit per 10 files; engine at or below about 1.5 KB per file and state at or below about 670 B per file; the Manifest of a large Source streamed within about 20 MB.

## Secret Store

- Per-account encrypted file store; no OS-keychain backend in v1; DPAPI, Keychain and env-file wrapper patterns stay documented as scheduler samples.
- AES-256-GCM with the Secret's name as associated data. The key is derived with HKDF-SHA-512 from a random 256-bit master key (generated once per account from the OS RNG, in a separate owner-only key file: `0600` on Unix, owner-only ACL on Windows), with the salt, machine ID, account name and secret name as inputs. The file format records its algorithm identifiers (cipher, KDF hash) so a later change is a format upgrade.
- A value that cannot be decrypted reads as unset and is reported unreadable. A machine with no stable ID cannot use the store; there is no fallback key.
- Machine ID read directly, no subprocess: registry `MachineGuid` (Windows), IOKit `IOPlatformUUID` (macOS), `/etc/machine-id` with fallback `/var/lib/dbus/machine-id` (Linux).
- Location: the per-account folder (`%APPDATA%\SftpUploader`, `~/Library/Application Support/SftpUploader`, `~/.config/sftpuploader`), owner-only, separate from the machine-wide Upload State.
- `--set-secret <name>` reads a prompt or stdin, never argv; `--clear-secret`; `--list-secrets` shows names and state (set / unset / unreadable), never values. GUI and TUI have separate Save and Clear buttons writing immediately and never displaying values. Values live in a zeroizing type, never logged.
- Environment variables win over the store; `<NAME>_FILE` variables point at a file holding the value.
- Future (not v1): keep master-key storage replaceable so it can later be wrapped by DPAPI, Keychain, the Linux keyring or a TPM.

## Configuration

- **Format:** TOML for Machine Config, User Overrides and packaging profiles. The UIs save with a comment-preserving editor (`toml_edit`), atomically (temp file then rename), keeping permissions.
- **Layers, low to high:** defaults, Machine Config, User Overrides, environment variables, CLI flags. A **Locked Setting** is one supplied by environment or a flag.
- **Machine Config location:** `config.toml` in the Data Directory (owner-writable, group-readable); `--data-dir` moves it with the state; `--config <path>` overrides. User Overrides live in the per-account folder.
- **Everyone may edit everything** (amendments): when Machine Config is writable for the account, edits (including Destination, Sources, rules) go there; when it is not, they are saved as the user's overrides, shadow the machine value for that user only, are shown as "your override" next to the machine value, and can be reverted. A user can add Sources of their own (name must not collide with a machine Source) and remove only their own. Rule lists concatenate (machine rules first, then the user's own); machine rules are editable only when Machine Config is writable and are never removable by a user. A headless run under a service account reads the same layering for that account, so a user's personal Sources are not seen by a scheduler running under another account.
- **Validation:** unknown keys are errors; `schema_version`; all problems reported with key path and a suggestion, errors separated from warnings; `--validate-config` exits 2 on errors and prints warnings without failing. Patterns are checked for dialect errors (lookaround, backreferences) at load.
- **Packaging profile file:** TOML with `name` and `profile_version`; holds rules, group and run patterns, mask patterns, compress patterns, and `large_file_warn_mib`. A Source references it by name (resolved to a file; machine profiles beside the config, the user's own in the per-account profile folder). Lists concatenate (profile entries first, then the Source's own), Source scalars override. The version bumps and the SHA-256 is recomputed on each save; the SHA-256 goes into the Manifest. Patterns only, never real identifiers. A profile in use cannot be deleted; a read-only machine profile is edited by duplicating it into the user's own folder. Import validates schema and dialect before accepting.
