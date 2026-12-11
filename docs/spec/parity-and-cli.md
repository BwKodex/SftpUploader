# Parity, CLI and settings

## Behaviour oracle

The .NET tool defines correct behaviour for everything not changed by this spec. Differences are listed in the other files; anything not mentioned behaves as in .NET. Tests compare against .NET-produced fixtures (see delivery.md).

## CLI

One binary, `sftpuploader`. Flags carry over from .NET; scheduler samples keep working.

Valued flags: `--source <name>` (repeatable; `--source <name>=<path>` additionally overrides the Source path for a Dry Run), `--report <path>`, `--report-format <json|csv>`, `--export-run <run-id>`, `--limit <n>`, `--log-level <level>`, `--data-dir <path>`, `--set-secret <name>`, `--clear-secret <name>`, `--config <path>` (new), `--retry-failed <run-id>` (new).

Switches: `--headless`, `--dry-run`, `--strict` (new: Dry Run warnings exit 1), `--rehash-all`, `--list-runs`, `--validate-config`, `--check-connection`, `--init-data-dir`, `--list-secrets`, `--version`, `--help`, `--configure`, `--tui`.

New subcommands: `restore --from <dir> --to <dir> [--dry-run]`; `diagnostics --out <file>`; `print-scheduler-sample <systemd|cron|launchd|task-scheduler|wrapper>`.

Restrictions kept from .NET: `--tui` accepts only `--data-dir` and `--log-level` (and `--config`); `--configure` likewise.

`--retry-failed <run-id>` is the CLI form of the GUI and terminal UI retry: it starts an upload Run limited to the files that failed in the named past Run (the id as shown by `--list-runs`), over that Run's Sources unless `--source` narrows them. It is a Run with `retryOf` set, so it takes the run lock, writes its own Run History entry and uses the same exit codes. It cannot be combined with `--dry-run`. An unknown run id, or a Run with no failed files, exits 2 with a clear message.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | OK |
| 1 | Some files or Archives failed (also: Dry Run warnings under `--strict`) |
| 2 | Configuration or environment error (also: terminal UI refused to start) |
| 3 | Connect or authentication failed (including an unaccepted host key, and `key_exchange = "require"` against a server with no hybrid) |
| 4 | Run lock held by another Run |
| 70 | Internal error (a caught panic). New. |
| 130 | Cancelled |

### Headless output

stdout carries exactly one summary line (for example `succeeded=12 skipped=340 failed=0 exit=0 report=<path>`). The log goes to stderr and to the log file. In an interactive terminal (stderr not redirected, `TERM` set and not dumb, `CI` unset) stderr also carries a one-line live status, cut to the terminal width, never left in front of a log line. While uploading, the log file gets a `progress:` line every 10 s (counts, bytes, speed, ETA; no file names), file only.

## Settings table

TOML keys are `snake_case`. Environment variable = `SFTPUPLOADER_` + key path uppercased with `.` replaced by `__` (for example `upload.max_parallel_uploads` becomes `SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS`). Layers, low to high: built-in default, Machine Config, User Overrides, environment, CLI flag. Enums are lowercase snake_case in TOML.

### `[sftp]` (Destination)

| Key | Type / values | Default |
|---|---|---|
| `host` | string | none |
| `port` | int | 22 |
| `username` | string | none |
| `auth_method` | `password` \| `private_key` | `password` |
| `private_key_path` | path | none |
| `host_key_fingerprint` | string (SHA256 or MD5 form) | none (prompt on first connection) |
| `remote_root` | string | `/` |
| `remote_access` | `auto` \| `read_write` \| `write_only` | `auto` |
| `upload_strategy` | `part_then_rename` \| `direct` | `part_then_rename` |
| `connect_timeout_seconds` | int | 30 |
| `keep_alive_seconds` | int | 30 |
| `key_exchange` (new) | `prefer` \| `require` \| `classical` | `prefer` |

### `[[source]]` (repeatable)

| Key | Type / values | Default |
|---|---|---|
| `name` | string, unique | required |
| `type` | `directory` \| `s3` | `directory` |
| `enabled` | bool | true |
| `directory` | path (`directory` type; the .NET `Path`) | required for directory |
| `follow_symlinks` | bool | false |
| `endpoint`, `bucket`, `prefix`, `region` | string (`s3` type) | none |
| `force_path_style` | bool (`s3` type) | false |
| `remote_path` | string, under `sftp.remote_root` | none |
| `packaging_policy` (new) | `upload` \| `archive` | `upload` |
| `profile` (new) | profile name | none |
| `ignore.files`, `ignore.patterns` | string lists | empty |
| `rules` (new, see packaging.md) | ignore / keep / archive rule lists | empty |
| `group_pattern`, `run_pattern` (new) | regex with `(?<group>…)` / `(?<run>…)` | none |
| `scan.min_file_age_seconds` | int, overrides global | global |
| `scan.modified_before` | timestamp | none |
| `after_upload.on_success`, `.on_failure` | `{ action = "none"\|"move", path, bucket, prefix }` | `none` (Directory Sources move to `path`, S3 Sources to `prefix` in `bucket`, default the Source's own; never inside the Source) |

S3 secrets are supplied per Source by the Secret Store or environment (names below).

### Global sections

| Section.key | Type / values | Default |
|---|---|---|
| `ignore.use_defaults` | bool | true |
| `ignore.files`, `ignore.patterns` | string lists | empty |
| `archive.staging_path` | path | auto |
| `archive.max_parallel_builds` | int | 1 |
| `archive.min_free_space_bytes` | int | 1073741824 |
| `archive.warn_above_bytes` | int | 53687091200 |
| `archive.rules` | legacy rules: `name`, `pattern`, `grouping` (`per_directory`\|`per_rule`), `archive_name`, `min_files` | empty; `archive_name` default `{rule}-{dir}.zip`, `min_files` 1 |
| `scan.min_file_age_seconds` | int | 0 |
| `scan.modified_before` | timestamp | none |
| `manifest.json_name` | string | `manifest.json` |
| `manifest.flat_name` | string | `manifest.sha256` |
| `manifest.write_flat` | bool | false |
| `manifest.in_progress_suffix` | string | `.inprogress` |
| `upload.max_parallel_uploads` | int | 3 |
| `upload.verify_after_upload` | `off`\|`size`\|`hash`\|`read_back` | `off` |
| `upload.rehash_all` | bool | false |
| `upload.verify_remote` | `off`\|`size`\|`hash`\|`read_back` | `off` |
| `upload.verify_command` | string with `{path}` | `sha256sum -- {path}` |
| `upload.verify_timeout_seconds` | int | 3600 |
| `upload.move_failures_are_errors` | bool | false |
| `plan.large_file_warn_mib` (new) | int | 100 |
| `retry.max_attempts` | int | 3 |
| `retry.base_delay_seconds` | int | 2 |
| `retry.max_delay_seconds` | int | 60 |
| `state.path` | path (Data Directory) | OS default |
| `state.access_group` | string | OS default |
| `state.run_files_retention_days` | int | 180 |
| `state.missing_retention_days` | int | 90 |
| `state.heartbeat_seconds` | int | 15 |
| `state.stale_after_seconds` | int | 60 |
| `state.cancel_poll_seconds` | int | 5 |
| `report.directory` | path | auto |
| `report.format` | `json`\|`csv` | `json` |
| `report.file_name_pattern` | string | `run-{runId}.{format}` |
| `logging.level` | `error`\|`warn`\|`info`\|`debug`\|`trace` | `info` |
| `logging.directory` | path | per-account log folder |
| `logging.retain_days` | int | 14 |
| `logging.console` (new form) | `auto`\|`always`\|`never` | `auto` (stderr in headless) |
| `logging.format` (new) | `text`\|`json` | `text` |
| `ui.theme` | `dark`\|`light`\|`system` (GUI only) | `dark` |
| `ui.log_level` | as `logging.level` (GUI log pane only) | `info` |

Dropped from .NET: the raw NLog section, log level `fatal`, anything .NET-specific. `schema_version` (int) is a new top-level key.

### Secrets (environment variable names)

`SFTPUPLOADER_SFTP_PASSWORD`, `SFTPUPLOADER_SFTP_KEY_PASSPHRASE`, `SFTPUPLOADER_S3_<SOURCE>_ACCESS_KEY`, `SFTPUPLOADER_S3_<SOURCE>_SECRET_KEY` (`<SOURCE>` is the Source name uppercased, other characters `_`). Each also accepts a `_FILE` variant naming a file that holds the value. Environment wins over the Secret Store.
