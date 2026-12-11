# Packaging model

Sources: tickets on the packaging rule model, Archive naming and restore, Dry Run safety net, Manifest additions, and the deterministic zip contract research.

## Packaging policy and rules

Each Source has a **Packaging Policy**:

- `upload` (default): every file is uploaded individually, as on disk. Only files matched by an Archive rule are packed.
- `archive`: every file that no rule ignores or keeps is packed into Archives.

Rule kinds, all regexes on the Source-relative path (Rust `regex` dialect; case-insensitive; no lookaround or backreferences; named groups allowed):

- **Ignore**: never uploaded or packed.
- **Keep** (new): uploaded as-is, even under `archive`. May declare a **Companion**: a path transform naming its data file (for example an index). A companion is kept as-is only if its data file was found in the scan and is itself kept; otherwise it falls to the default policy.
- **Archive**: packed; has a name (the `{rule}` placeholder).

Fixed precedence: Ignore > Keep > Archive or policy default. No ordering inside a kind.

## Grouping and run units

- `group_pattern`: regex with a named capture `(?<group>…)`. A file belongs to a **Group** when exactly one distinct value is found in its path; none or several makes it run-level. A group is the whole captured string (a rerun is its own group).
- `run_pattern`: optional, `(?<run>…)`. Absent means the Source root is one **Run Unit**.
- Archive set = (run unit x group), plus one run-level Archive per run unit; files with no run unit go to a Source-level run-level Archive.
- **Archive identity** = (Archive rule if any, run unit, group), under both policies. With no group or run patterns it collapses to one Archive per Archive rule, as in .NET.
- Patterns live in config or a packaging profile only; the tool stores no real identifiers and discovers the group set from the scanned tree.
- **Too Recent** semantics apply per Archive: deferred as a whole; a changed member re-uploads that Archive; a run-level Archive keeps deferring until its run unit settles.

## Archive names and entries

- Entry name = the member's full path relative to the Source, identical to the Manifest member path, so extracting every Archive from the Source root rebuilds the tree. Legacy `per_directory` Archives keep directory-relative names (Manifest field `entryBase`). Document that a manual `unzip` inside a run folder repeats the prefix (use `-d`).
- Name template placeholders: `{rule}`, `{dir}`, `{date}` (as in .NET) plus `{run}`, `{group}`. A `/` in a template creates a directory under the Source's remote path. Defaults: grouped `{run}/{group}.zip`; run-level `{run}/_run.zip`; no run pattern omits `{run}/`; without group or run patterns the default stays `{rule}-{dir}.zip`.
- Placeholder values are percent-encoded outside `[A-Za-z0-9._-]`.
- `NameCollision` unchanged: the colliding Archive is not uploaded, fails with a reason, the Run exits 1.

## Deterministic zip bytes

A hand-written writer, not a general zip crate. Stored entries only (default); UTF-8 names sorted by UTF-16 ordinal; fixed 1980-01-01 DOS timestamp and fixed version/flag/attribute fields; a data descriptor per entry; Zip64 triggered by declared size, entry count, or directory offset/size thresholds; standard CRC-32. The 468-byte golden file and the fixture list (declared-size Zip64, size boundaries, entry-count boundaries, UTF-16 ordering, empty file, empty archive) define the contract. Only stored-only Archives must match .NET bytes.

Optional compression: members matching the profile's `compress_patterns` are deflated with a pinned encoder (fixed crate and level, golden-tested here). Upgrading the encoder changes those Archives' bytes and re-uploads them. The Manifest records `compression: "deflate"` per member.

## Dry Run and Plan Summary

- A Dry Run is offline: no SFTP connection, no Secrets. `--source <name>=<path>` overrides a Source's path for the run (use a copy of the data elsewhere).
- The per-file Report stays local (real paths, never exported).
- The **Plan Summary** is the only exportable artefact: counts and sizes per rule, per Archive set and per default-routed bucket, no real paths. Where a file must be shown it appears as a **Shape**: group and run captures become `{group}` / `{run}`, other digit runs `#`, extension kept; the profile may add ordered mask patterns (regex to token).
- Large files: files planned into an Archive above `plan.large_file_warn_mib` (default 100) are reported as count, largest size and shapes. Warnings are non-fatal (exit 0); `--strict` makes any warning exit 1.
- **Default-routed** files (matched no rule, fell to the policy) are listed separately (shapes, counts, sizes) under both policies; ignored files get counts only.
- Deterministic and diffable: sorted, no timestamps except the header, a `summaryVersion` field; plain `diff` suffices.

## Manifest (schema v1, additive)

Still `schemaVersion: 1`; the JSON Schema `$id` is unchanged (title and description renamed to SftpUploader). New optional fields:

- Archive entries (tree nodes and flat `members`): `rule`, `runUnit`, `group` (omitted when not applicable; a run-level Archive has `runUnit` and no `group`).
- Archive field `entryBase`: only for legacy `per_directory` Archives.
- Member field `compression: "deflate"` (absent means stored).
- Top-level `packaging`: `policy`, `profile` (name, version, SHA-256 of the profile file), and `encoder` (name, version, level) when deflate is used.

One Manifest per Source, listing all run units and groups, written by the streaming writer (a Source of 100,000 files within about 20 MB of extra heap). `toolVersion` equals the tool's CalVer, no commit suffix.

## Restore

`sftpuploader restore --from <dir> --to <dir> [--dry-run]`: a local directory holding the downloaded objects plus the Manifest (latest `generatedAt` if run-stamped). Copies kept files, extracts members, verifies every SHA-256 against the Manifest, never overwrites a differing file; exit codes as other commands. A core-crate function so the GUI Restore screen calls the same code. Restoring directly from the server is out of scope.
