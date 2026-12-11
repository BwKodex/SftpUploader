# SFTP stack and security

## Library

`russh` + `russh-sftp` (Tokio-native). `ssh2`/libssh2 is rejected: no released posix-rename, blocking-only, acknowledged bytes not derivable. Pin exact versions (`russh-sftp` 4.0 is new; upstream issue 118 describes a 10 s request timeout on slow pipelined uploads).

Uploads use `RawSftpSession::write_nowait` with a bounded in-flight window, so bytes are counted when the server acknowledges them (not when queued). This also gives streaming SHA-256 with backpressure and the monotonic acknowledged-byte progress contract.

## Behaviours to port (the library does not provide them)

- MD5 host-key fingerprints, computed manually (SHA-256 is native).
- `posix-rename@openssh.com` with a fallback policy when the server reports it unsupported.
- Manual recursive mkdir.
- Legacy PEM RSA keys with non-AES-128-CBC ciphers (convert before use); passphrase ed25519 and RSA keys.
- Write-only accounts (`remote_access = write_only`): the upload path issues no STAT, READDIR or READ; `.part` files may be left behind and cannot be deleted.
- Upload strategies `part_then_rename` and `direct`; verification levels `off`, `size`, `hash`, `read_back` (and the remote verify command).

## Key exchange policy

`russh` 0.66.1 offers hybrid post-quantum exchanges: `mlkem768x25519-sha256` (first in the default list), `mlkem768nistp256-sha256` and `mlkem1024nistp384-sha384` (only through the post-quantum preset), and `sntrup761x25519-sha512` behind a non-default feature that pins a pre-release dependency (not enabled).

Setting `sftp.key_exchange`:

- `prefer` (default): offer hybrids first with classical fallbacks; record the negotiated algorithm and warn when a session is classical.
- `require`: offer only hybrids (`Preferred::POST_QUANTUM`); against a server without one the connection fails (exit 3).
- `classical`: do not offer hybrids (escape hatch for servers that mishandle large key-exchange messages).

Every Run that connects emits a `kexNegotiated` event (algorithm, whether it is post-quantum); the CLI logs it to stderr. Under `require` the key-exchange completion hook also refuses a classical result, at the first exchange (before authentication) and at every rekey (see risks-and-adrs.md, item 2).

OpenSSH 9.0+ defaults to a sntrup hybrid, 9.9 added ML-KEM, 10.0 made it default-first, 10.1 warns on non-PQ sessions. The AES-256-GCM / HKDF-SHA-512 Secret Store needs no change for post-quantum safety; the real exposure is the key exchange.

## Host keys

Pinned by `host_key_fingerprint` (SHA-256 or MD5 form). With none configured, the first connection of a Run that connects asks the user (GUI modal, terminal UI dialog, CLI exits 3 in headless mode unless a fingerprint is configured); accepting saves the key. A Dry Run never connects and never prompts.

## Secrets handling (summary)

Values never appear in argv, logs, the Manifest, the Report, the Plan Summary or a Diagnostics Bundle. Environment wins over the store. See state-secrets-config.md.
