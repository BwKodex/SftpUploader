# Open risks, owed spikes and ADR candidates

## Open risks and owed verifications

1. **Live-server behaviour is unproven.** The SFTP library was chosen from source reading and docs; nothing ran against a live write-only server. Mitigation: spike S01 and the permanent container suite (W11). `russh-sftp` 4.0 is new and has a known timeout issue on slow pipelined uploads: pin versions and test slow-link behaviour.
2. **Key exchange details.** Answered (russh 0.66.1, source reading plus container tests in `crates/sftpuploader-engine/tests/kex_container.rs`): an error from the key-exchange completion hook (`kex_done`) ends the connection before authentication: `client::connect` returns the error and no handle, and the server logs no authentication attempt. Rekeys build their KEXINIT from the same `client::Config::preferred` list and call `kex_done` again, so `require` keeps the restricted list and the hook re-checks every rekey. Still unverified: what the real target servers offer (Windows OpenSSH, Bitvise, Tectia, ProFTPD, MINA SSHD, hosted services were not researched). `require` could lock users out of classical-only servers: it is opt-in. Spike S02.
3. **macOS first launch.** Several steps are unverified on a real Mac (the `xattr` recipe, behaviour on macOS 14 and earlier, quarantine propagation, a quarantined bare CLI). Spike S03 and the release checklist.
4. **Memory at very large Sources.** The .NET tool holds about 1.5 KB per file in the engine plus about 670 B per file of state; 1,000,000 files needs about 2 GB. The rewrite keeps these as non-regression targets, not improvements. Streaming the listing against a sorted read of the state is a larger change and is left for later.
5. **Rule dialect change.** Rules move from the .NET regex dialect to the linear-time Rust `regex` dialect; rules that used lookaround must be rewritten (clean break). Validation flags them, and `fancy-regex` is a possible later opt-in.
6. **Compression determinism.** Opt-in deflate is deterministic only for a pinned encoder; an encoder upgrade re-uploads those Archives.
7. **Per-user overrides vs schedulers.** A user's personal Sources and overrides are invisible to a scheduler running under another account. Documented, but a likely source of support questions.
8. **Unsigned Windows and ad-hoc macOS builds** mean first-launch friction for every recipient. Accepted; documented in Help and the release notes.
9. **Public repository.** The spec and fixtures must stay generic and synthetic; the private requirements file is never quoted. The deterministic zip contract stays on a local-only branch.

## ADR candidates (offered, not written)

Hard to reverse, surprising without context, and the result of a real trade-off:

1. Clean break from .NET config, Upload State and Secret Store (no migration), with the Manifest kept at schema v1 additive-only.
2. Secret Store format: per-account file, AES-256-GCM, HKDF-SHA-512 over a random master key in a separate file plus machine ID, algorithm identifiers in the format, no OS keychain in v1.
3. Rust `regex` dialect for rules (linear time, no lookaround) instead of a backtracking engine.
4. One machine-wide run lock and one shared SQLite state per Data Directory, administrator-initialised.
5. Per-user overrides of Machine Config (including Sources and Destination) instead of a read-only Machine Config.
6. Hand-written deterministic zip writer, byte-compatible with the .NET output for stored-only Archives.
7. CalVer `YYYY.M.MICRO` with a Manifest schema version independent of the tool version.
8. Ad-hoc macOS signing and unsigned Windows builds with documented first-launch steps, no auto-updater.
