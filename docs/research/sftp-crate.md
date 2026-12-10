# Research: Rust SFTP stack for the required behaviours

Issue: #2 (part of #1). Researched 2026-12-10 against the default branches of each repo and crates.io metadata.
Method: read crate source, docs and issue trackers directly. Nothing here was exercised against a live server; claims are "source-read", not run. Verify with a spike (see "Open verification") before committing.

## Recommendation

Use **`russh` + `russh-sftp`** (Tokio-native, pure Rust). Drive uploads through `russh-sftp`'s **`RawSftpSession`** (public `write_nowait` + `PendingWrite`) rather than the `AsyncWrite` impl of `File`, because only the raw API exposes per-request acknowledgements, which byte-accurate acknowledged progress needs.

`ssh2` (libssh2) is rejected mainly because its Rust binding cannot do `posix-rename@openssh.com`, and because it is blocking-only, so it needs `spawn_blocking` plumbing inside a Tokio/Tauri app.

## Candidates and maturity (crates.io, 2026-12-10)

| Crate | Version | Last release | Downloads | Notes |
|---|---|---|---|---|
| `russh` | 0.66.1 | 2026-12-05 | ~13.0M | Tokio, pure Rust, `warp-tech/russh` |
| `russh-sftp` | 4.0.0 | 2026-11-21 | ~6.1M | Client and server, `AspectUnk/russh-sftp`; dev-depends on russh 0.65 |
| `ssh2` | 0.9.7 | 2026-11-10 | ~9.3M | Bindings to C libssh2, `rust-lang/ssh2-rs` |
| `openssh-sftp-client` | 0.15.12 | 2026-11-04 | ~2.8M | Wraps the system `ssh` binary; not evaluated in depth |
| `async-ssh2-tokio` | 0.14.0 | 2026-11-20 | ~0.28M | Thin wrapper over russh; adds little here |

Sources: `https://crates.io/api/v1/crates/<name>`; repos https://github.com/warp-tech/russh, https://github.com/AspectUnk/russh-sftp, https://github.com/rust-lang/ssh2-rs.

russh-sftp 4.0 is brand new (read-ahead and pipelined writes landed in 4.0) and its tracker shows young-release bugs fixed weekly (e.g. #98, #100, #102, #104, #110 closed Sept-Nov 2026). Workable but still moving; pin exact versions.

## Behaviour matrix

| Behaviour | russh + russh-sftp | ssh2 / libssh2 |
|---|---|---|
| Host-key pin by SHA256 before auth | Yes | Yes (SHA256, SHA1, MD5) |
| Host-key pin by MD5 | Manual (MD5 over key blob) | Yes, built in |
| `.part` then atomic `posix-rename@openssh.com` | Yes, `SftpSession::posix_rename` | No in `ssh2` crate; C API only on libssh2 master, unreleased |
| Recursive mkdir | Manual loop (all libs) | Manual loop |
| Write-only account (no list/stat/read) | Yes, upload path needs none of them | Blocked by rename gap |
| Passphrase ed25519 and RSA keys | Yes, with format caveats | Depends on libssh2 crypto backend |
| Byte-accurate acknowledged progress | Yes via `RawSftpSession::write_nowait` | Not reliably (write-ahead) |
| Streaming SHA-256 with backpressure | Yes, caller-controlled bounded window | Possible, blocking loop |
| Cancellation | Yes, drop futures / abort task | Awkward; blocking calls |
| Tokio/Tauri fit | Native | `spawn_blocking` required |

## Evidence per behaviour

### Host-key pinning before authentication (russh)
`russh::client::Handler::check_server_key` is called during key exchange, after the library verifies the kex signature and before any authentication request. The trait docs say the default implementation rejects all keys and that trust is the implementer's decision. Returning `Ok(false)` yields `Error::UnknownKey` and the connection aborts (`russh/src/client/mod.rs`, kex handling and the `Handler` trait docs). Compute the fingerprint of the supplied `PublicKey` (via `ssh-key`, `fingerprint(HashAlg::Sha256)`, giving the `SHA256:...` form) and compare in constant time.

Gap: `ssh-key` fingerprints are SHA-256/SHA-512 only. MD5 (legacy `aa:bb:...`) must be computed by hand: MD5 over the SSH wire-format public key blob, using the `md5` crate. russh uses `md5` only for legacy PEM key decryption (`russh/src/keys/format/pkcs5.rs`), not for host-key fingerprints. Certificates arrive as `PublicKeyOrCertificate`; decide whether to pin the certificate or reject.

### Host-key pinning (ssh2)
`Session::host_key_hash(HashType::{Md5,Sha1,Sha256})` returns the raw digest after `handshake()` and before any `userauth_*` call (`ssh2-rs/src/session.rs`, `libssh2_hostkey_hash`). Works, MD5 built in; the check is manual between handshake and auth.

### Atomic rename
- russh-sftp: `SftpSession::posix_rename` sends `posix-rename@openssh.com` only if the server advertised extension version `1` in SSH_FXP_VERSION, and returns `Ok(false)` otherwise (`src/client/session.rs`). The caller must choose a fallback (plain SFTP v3 `rename` is not atomic-overwrite and fails if the target exists). `RawSftpSession::posix_rename` is the unconditional form.
- ssh2: `Sftp::rename(src, dst, Option<RenameFlags>)` wraps `libssh2_sftp_rename_ex` (SSH_FXP_RENAME with OVERWRITE/ATOMIC/NATIVE flags, which are hints, not the OpenSSH extension). A grep of the ssh2-rs tree finds no `posix_rename` binding. libssh2 master has `libssh2_sftp_posix_rename_ex` (`src/sftp.c`, `docs/libssh2_sftp_posix_rename_ex.md`) but the latest libssh2 release is 1.11.1 (2024-10-16), and an earlier attempt, PR #1386, was closed unmerged. Even with a bumped libssh2, ssh2-rs would need new bindings. This fails the stated requirement.

### Recursive mkdir
No library provides it. russh-sftp exposes single-level `create_dir` (SSH_FXP_MKDIR). Loop over path components, issue MKDIR for each, tolerate failure for "already exists". OpenSSH's server returns generic `SSH_FX_FAILURE` for an existing directory, so with write-only accounts (no STAT) "exists" cannot be distinguished from "denied" at that step; continue and let the later file open report the real error. Same for ssh2 (`Sftp::mkdir`).

### Write-only accounts
For russh-sftp the upload path is INIT/VERSION (plus optional `limits@openssh.com` request), MKDIR, OPEN, WRITE..., CLOSE, EXTENDED posix-rename. `SftpSession::new_with_config` performs only init and the limits query (`src/client/session.rs`); `open_with_flags`, `File::poll_write`, `poll_shutdown` (drain acks, then CLOSE) and `posix_rename` issue no STAT, READDIR or READ. Avoid `File::metadata`, `SeekFrom::End` (fetches file size), `try_exists`, `read_dir`, `canonicalize`. `SftpSession::create` uses `CREATE|TRUNCATE|WRITE`; use `open_with_flags` for explicit control. Caveat: a server-side restriction (chroot, ACL, `sftp-server` permission flags) may still deny a rename; confirm against a real write-only target (not tested).

### Passphrase-protected keys
`russh::keys::decode_secret_key(&str, Option<&str>)` and `load_secret_key` (`russh/src/keys/format/mod.rs`) accept a passphrase. Formats from source: OpenSSH (`BEGIN OPENSSH PRIVATE KEY`; ed25519 with AES-CTR has a unit test using a passphrase), PKCS#8 encrypted, PuTTY PPK, and legacy PKCS#5 PEM RSA (`DEK-Info`; only `AES-128-CBC` is recognised in the parser). Features `key-rsa` and `key-encryption` are on by default. For RSA auth call `Handle::best_supported_rsa_hash()` and pass the result in `PrivateKeyWithHashAlg`; otherwise servers that reject SHA-1 `ssh-rsa` will refuse. That call waits up to 1 s for the server's `server-sig-algs` EXT_INFO. Gap: legacy PEM RSA keys encrypted with other ciphers (e.g. DES-EDE3-CBC, AES-256-CBC) look unsupported by this parser; users can convert with `ssh-keygen -p -m PKCS8` or use OpenSSH-format keys. Verify with `ssh-keygen` fixtures.
ssh2: `userauth_pubkey_memory(user, pubkey, privatekey, passphrase)` delegates to libssh2, whose format support depends on its crypto backend; not pursued since ssh2 is eliminated by the rename gap.

### Byte-accurate acknowledged progress
- russh-sftp `File` implements `AsyncWrite`, but `poll_write` sends a WRITE and returns `Ready(len)` immediately, pushing the reply onto `write_acks`; it blocks only when `max_concurrent_writes` (default 16) acks are outstanding (`src/client/fs/file.rs`). Bytes reported by `AsyncWrite` are therefore "queued", not "acknowledged": progress overstates by up to 16 x 32 KiB (defaults) plus transport buffers, and a failed ack surfaces only on a later write, flush or shutdown.
- `RawSftpSession::write_nowait(handle, offset, &[u8]) -> PendingWrite` (public, `src/client/rawsession.rs`) returns a future resolving to the server `Status` for that request. Keep a bounded queue of `(PendingWrite, len)`; add `len` to the progress counter only when its status is OK. That is exactly acknowledged bytes. A dropped `PendingWrite` discards the reply.
- ssh2/libssh2: `libssh2_sftp_write` docs ("WRITE AHEAD") say it returns once the first of several packets is acknowledged and "more data has been sent off but is not acked yet when this function returns". Acked bytes cannot be derived exactly.

### Streaming SHA-256 with backpressure
Read the local file in chunks (<= `max_write_packet_len`, default 32 KiB, further capped by `limits@openssh.com` `write_len` and `max_packet_len`; the raw API rejects over-limit writes with `Error::Limited`). For each chunk: update `sha2::Sha256`, `write_nowait` at the running offset, push to the in-flight queue, and when the queue holds N entries await the oldest before reading more. Memory is bounded by N x chunk size and hashing is single pass over exactly the bytes sent, in order. Beneath that, russh channel writers wait for the SSH channel window (`russh/src/channels/io/tx.rs`), a second backpressure layer. Report "done" only after all acks plus CLOSE succeed. Under write-only constraints there is no read-back, so the digest is local evidence only (a server-side hash extension was not investigated).

### Cancellation
russh and russh-sftp operations are Tokio futures: dropping the upload future or aborting its task stops sending. `File` drop closes the handle but does not await the reply (documented in `file.rs`: pending write errors and close status are discarded). For cancel: stop writing, optionally `close()` and best-effort `remove_file` the `.part` (needs REMOVE permission, which a write-only account may lack, so a leftover `.part` must be an accepted outcome), then `Handle::disconnect`. Wrap the loop in `tokio::select!` against a `CancellationToken` (`tokio-util` is already a russh-sftp dependency). Because the rename happens only after all acks, a cancelled upload never exposes a partial file under the final name. ssh2: blocking calls cannot be interrupted from outside except by timeouts or by checking a flag between chunks.

### Tokio / Tauri fit
russh is Tokio-native (`russh/Cargo.toml`; default crypto backend `aws-lc-rs`, `ring` selectable; no system libssh2/OpenSSL needed). russh-sftp depends only on `tokio` features `io-util, rt, sync, time, macros` and takes any `AsyncRead + AsyncWrite + Unpin + Send` stream, so it plugs in via `Channel::into_stream()` after `request_subsystem("sftp")` (`russh/src/channels/mod.rs`). It runs inside Tauri's Tokio runtime via `tauri::async_runtime::spawn`, emitting progress as events. ssh2 would need `spawn_blocking` threads, a lock around the session, and C library packaging per platform (a vendored OpenSSL option exists).

## Gaps and risks (russh route)

1. russh-sftp 4.0 is very new. `request_timeout_secs` (default 10) counts time spent behind queued replies; open issue AspectUnk/russh-sftp#118 reports pipelined uploads timing out below ~50 KB/s with the defaults (16 x 32 KiB in flight). Mitigate with a longer timeout (that reporter uses 60 s), fewer writes in flight, or the own-window design above.
2. Version coupling: russh-sftp 4.0.0 dev-tests against russh 0.65 while russh is at 0.66.1. It takes a generic stream so this should not matter; confirm.
3. MD5 pinning is manual; legacy PEM RSA cipher coverage is narrow.
4. No upstream recursive mkdir; failure-vs-exists ambiguity under write-only accounts.
5. `posix_rename` returns `Ok(false)` on servers without the extension; needs an explicit policy (error, or documented non-atomic fallback).
6. Nothing here was run against a real server, least of all one with a write-only account.

## Other options considered
- `openssh-sftp-client` / `openssh`: spawn the system `ssh` binary, so host-key and auth policy are delegated to OpenSSH and a binary must exist on user machines; poor fit for app-controlled fingerprint pinning. Not examined in depth.
- `async-ssh2-tokio`: convenience wrapper over russh; no help for raw-write control.
- Shelling out to `sftp`/`scp`: loses acknowledged-byte progress and cancellation fidelity.

## Open verification (suggested spike)
1. Against OpenSSH with a write-only account, run: pin check, mkdir loop, OPEN `.part`, pipelined `write_nowait`, CLOSE, `posix_rename`. Confirm no STAT/READDIR is issued (server log at DEBUG).
2. `ssh-keygen` fixtures: ed25519 (OpenSSH, passphrase), RSA 3072 (OpenSSH and PKCS#8, passphrase); confirm decode and auth including `best_supported_rsa_hash`.
3. Throttle to ~50 KB/s to confirm the #118 behaviour and the chosen mitigation.
4. Cancel mid-upload: confirm no final-name file and a clean disconnect.

## Primary sources
- russh: https://github.com/warp-tech/russh (`russh/src/client/mod.rs`, `russh/src/keys/format/mod.rs`, `russh/src/channels/mod.rs`, `russh/src/channels/io/tx.rs`, `russh/Cargo.toml`)
- russh-sftp: https://github.com/AspectUnk/russh-sftp (`src/client/session.rs`, `src/client/rawsession.rs`, `src/client/fs/file.rs`, `src/client/mod.rs`), issue #118
- ssh2-rs: https://github.com/rust-lang/ssh2-rs (`src/session.rs`, `src/sftp.rs`, `src/lib.rs`)
- libssh2: https://github.com/libssh2/libssh2 (`src/sftp.c`, `docs/libssh2_sftp_write.md`, `docs/libssh2_sftp_posix_rename_ex.md`, PR #1386, releases)
- crates.io API for version and download figures
