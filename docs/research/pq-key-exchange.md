# Post-quantum key exchange: russh and common SFTP servers

Researched 2026-12-10. Question: which post-quantum (PQ) hybrid SSH key exchanges does `russh` support, which do OpenSSH and other common SFTP servers offer (and since when), how can a client prefer or require one, and what would it take for a russh-based client to prefer or insist on a hybrid exchange.

Motivation: a classical-only key exchange (e.g. curve25519) can be recorded now and decrypted later ("store now, decrypt later"). Only the key exchange needs to be PQ-hybrid to defend against that; symmetric ciphers are not the weak point (OpenSSH makes the same argument at <https://openssh.com/pq.html>).

Legend: **[V]** verified against a primary source cited inline; **[U]** unverified or inferred.

## Short answer

- russh (latest release 0.66.1, 2026-12-05) implements `mlkem768x25519-sha256`, and since 0.66.0 also `mlkem768nistp256-sha256` and `mlkem1024nistp384-sha384` (RFC 10042). `sntrup761x25519-sha512` and its `@openssh.com` alias exist behind a non-default feature. **[V]**
- In russh, the default client preference list already puts `mlkem768x25519-sha256` first, ahead of curve25519, but classical algorithms remain as fallbacks, so a downgrade to classical is silent unless the client prevents it. **[V]**
- russh 0.66.0+ has `Preferred::POST_QUANTUM`, a preference set containing only hybrid exchanges. Setting it as `client::Config::preferred` makes negotiation fail (error) against a server offering no hybrid. This is the "insist" mechanism and needs no fork or patch. **[V]**
- OpenSSH has offered a PQ hybrid by default since 9.0 (sntrup761x25519), added `mlkem768x25519-sha256` in 9.9, and made it the preferred default in 10.0. So any server running a reasonably current OpenSSH will accept an insisting client. **[V]**

## russh

Sources: crates.io release tarballs for 0.54.x to 0.66.1 (unpacked and grepped), `russh/src/negotiation.rs`, `russh/src/kex/*.rs`, `russh/Cargo.toml`, `README.md` in 0.66.1, and issues in the upstream repository (`Eugeny/russh`). Primary sources are the source and release artifacts themselves; I did not find a standalone changelog giving this history, so version attribution below comes from diffing release tarballs. **[V]**

### Algorithms and when they appeared

| Algorithm | Cargo feature | First release containing it | In default features | In default preference order |
|---|---|---|---|---|
| `mlkem768x25519-sha256` | `kex-mlkem` | 0.54.6 (2025-10-13); absent from 0.54.0 to 0.54.5 | yes | yes, first |
| `sntrup761x25519-sha512` and `...@openssh.com` | `kex-sntrup` (alias `sntrup`) | 0.62.2 (2026-07-06); absent from 0.62.1 | **no** (pre-release dependency) | only when the feature is on; then second and third |
| `mlkem768nistp256-sha256`, `mlkem1024nistp384-sha384` (RFC 10042) | `kex-mlkem-nistp` | 0.66.0 (2026-12-04) | yes (see note) | **no**, only in `POST_QUANTUM` |

Details:

- Default features in 0.66.1 include `kex-mlkem` and `kex-mlkem-nistp`; `kex-sntrup` is commented "Off by default: `sntrup-kem` is a pre-release", and the dependency is pinned `sntrup-kem = "=0.1.0-rc.0"`. ML-KEM uses the `ml-kem` 0.3 and `module-lattice` 0.2 crates. **[V]** (`Cargo.toml` in the 0.66.1 tarball)
- The 0.66.1 README labels the two NIST-curve hybrids "opt in" while the default feature list enables them; in practice they are compiled in but never offered unless the preference list names them. **[V]** (README and `Cargo.toml`, 0.66.1; the apparent mismatch is my reading, not a documented statement)
- The first-release attribution for `mlkem768x25519-sha256` rests on the string being present in 0.54.6 and absent in 0.54.0 to 0.54.5. Every later version I checked (0.55.0, 0.58.0, 0.60.0 to 0.66.1) contains it. **[V]**
- The NIST-curve hybrids came from a contributed change merged 2026-12-04 (upstream PR #843). Its description states there are no RFC test vectors and no independent implementation to test against; interop results were requested. Treat them as lightly tested. **[V]** (commit message of `hybrid_mlkem_nistp.rs`) The same description says the change was AI-authored and not yet reviewed line by line by a person. **[V]**
- Upstream issues #494 (mlkem), #626 and #778 (sntrup) tracking this support are closed. I found no open issue or PR about PQ key exchange. Open PRs seen touching kex-adjacent areas (#815 host-key check on rekey, #834 HASSH/name-list inspection) are not about PQ. **[V]** (GitHub issue search; search coverage by keyword is not exhaustive, so a differently-worded open item could be missed)
- Host-key (signature) PQ is separate: `key-mldsa` (`ssh-mldsa44-ed25519`) is a default feature in 0.66.1, tracked in closed issue #824. This does not affect key exchange confidentiality and is out of scope. **[V]**

### Default preference order (0.66.1)

`SAFE_KEX_ORDER` in `negotiation.rs`: `mlkem768x25519-sha256`, (`sntrup761x25519-sha512`, `sntrup761x25519-sha512@openssh.com` if `kex-sntrup`), `curve25519-sha256`, `curve25519-sha256@libssh.org`, `diffie-hellman-group-exchange-sha256`, DH groups 18/17/16/15, `diffie-hellman-group14-sha256`, plus the `ext-info-c/s` and strict-kex (`kex-strict-c/s-v00@openssh.com`) extension markers. **[V]**

`Preferred::DEFAULT` and `Preferred::COMPRESSED` use this list; `client::Config::preferred` defaults to `Preferred::default()`. **[V]**

### Prefer vs require in russh

How negotiation works: the client's own list order decides (first client entry also supported by the server), as in RFC 4253 section 7.1. **[V]** (`Preferred::select` in `negotiation.rs`; standard SSH semantics)

- **Prefer** (already the default): nothing to do for ML-KEM, since it is first. To add sntrup, enable the `kex-sntrup` feature (pre-release dependency; weigh that before using it in a release build). **[V]**
- **Require** (new in 0.66.0): `Preferred::POST_QUANTUM` is "`Preferred::DEFAULT` with only post-quantum hybrid key exchanges". Its kex list is `mlkem768x25519-sha256`, (sntrup variants if enabled), `mlkem768nistp256-sha256`, `mlkem1024nistp384-sha384`, plus the extension markers. A unit test in the crate (`post_quantum_refuses_classical_kex`) asserts that a peer offering only classical algorithms yields an error and that a hybrid is taken even when the peer lists it last. The failure is `Error::NoCommonAlgo`. **[V]** (`negotiation.rs` 0.66.0 and 0.66.1)
- Equivalent without that constant (works on older releases): build a `Preferred` with `kex: Cow::Borrowed(&[kex::MLKEM768X25519_SHA256, kex::EXTENSION_SUPPORT_AS_CLIENT, kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT])` and `..Preferred::DEFAULT`. `Preferred.kex` is a public `Cow<'static, [kex::Name]>`. Keep the strict-kex marker in the list, because the code derives "strict kex" from whether the local list contains it (`strict_kex_requested`). **[V]** (struct definition and `read_kex`)

Sketch (names as in 0.66.x; not compiled here **[U]**):

```rust
let config = russh::client::Config {
    preferred: russh::Preferred::POST_QUANTUM,
    ..Default::default()
};
```

### Defence in depth: confirm what was negotiated

The client `Handler` trait has `kex_done(&mut self, shared_secret: Option<&[u8]>, names: &Names, session: &mut Session)`, called after key exchange with the negotiated names; `Names.kex` is a public `kex::Name` (implements `AsRef<str>`). A handler can reject anything not in an allowlist. This is useful as an assertion that survives a later config change, and for logging the negotiated algorithm. **[V]** that the hook and fields exist (0.66.1 `client/mod.rs`, `negotiation.rs`). **[U]** whether returning an error from `kex_done` aborts the connection before any authentication data is sent; I did not trace this. Prefer the `Preferred` restriction as the primary enforcement and treat `kex_done` as a check to verify by test.

### Caveats for a russh-based client

1. Rekeys: negotiation runs again on rekey using the same preference list, so `POST_QUANTUM` also covers rekeys. **[U]** (inferred from the list being used in `read_kex` regardless of `KexCause`; not tested)
2. Interop with the NIST-curve hybrids is unproven (see above); an "insist" list limited to `mlkem768x25519-sha256` is the safest interoperable choice today.
3. The first-party NIST-curve names are RFC 10042 (as cited by the russh change). I did not fetch the RFC text, so its status and exact name are **[U]** beyond the citation in russh.
4. The strict-kex mitigation (`kex-strict-*-v00@openssh.com`, Terrapin) is separate from PQ but shares the list; do not drop those markers. **[V]**

## OpenSSH

Source: OpenSSH release notes, <https://www.openssh.com/releasenotes.html>, and <https://openssh.com/pq.html>, `ssh_config(5)` at <https://man.openbsd.org/ssh_config>. **[V]** unless noted.

| Release (date) | Change |
|---|---|
| 8.0 (2019-04-17) | Experimental `sntrup4591761x25519-sha512@tinyssh.org` (note text sits under "Changes since 7.9"; I attributed it to the following release **[U]** on release attribution). Disabled by default. |
| 8.5 (2021-03-03) | Replaced by `sntrup761x25519-sha512@openssh.com`, still disabled by default. (Release-notes text appears under 8.5's section.) |
| 8.9 (2022-02-23) | `sntrup761x25519-sha512@openssh.com` added to the default `KexAlgorithms` list, after ECDH and before DH groups. |
| 9.0 (2022-04-08) | `sntrup761x25519-sha512@openssh.com` made the default key exchange (client and server). |
| 9.9 (2024-09-19) | Adds `mlkem768x25519-sha256`, available by default; `sntrup761x25519-sha512` gains its IANA-assigned name alongside the `@openssh.com` name. |
| 9.9p2 (2025-02-18) | Fixes `mlkem768x25519-sha256` on big-endian systems. |
| 10.0 (2025-04-09) | `ssh(1)` uses `mlkem768x25519-sha256` by default (first in list). |
| 10.1 (2025-10-06) | `ssh(1)` warns when a non-PQ key agreement is negotiated; controlled by the new `WarnWeakCrypto` option (`no-pq-kex` flag disables just this warning). |
| 10.6 (2026-10-06) | `sshd` gains `WarnWeakCrypto` (on by default, logs when a client uses non-PQ key agreement). |

Current default client `KexAlgorithms` (from `ssh_config(5)`): `mlkem768x25519-sha256, sntrup761x25519-sha512, sntrup761x25519-sha512@openssh.com, curve25519-sha256, curve25519-sha256@libssh.org, ecdh-sha2-nistp256/384/521, diffie-hellman-group-exchange-sha256, diffie-hellman-group16-sha512, diffie-hellman-group18-sha512, diffie-hellman-group14-sha256`. OpenSSH's own docs state hybrid PQ has been the default since 9.0 and recommend all connections use PQ algorithms. **[V]**

How OpenSSH clients and servers prefer or require:

- Client: `KexAlgorithms` in `ssh_config`/`-o KexAlgorithms=...`. A leading `+` appends to the default set, `-` removes (wildcards allowed), `^` places at the head, and no prefix replaces the list. Setting `KexAlgorithms mlkem768x25519-sha256,sntrup761x25519-sha512` makes the client refuse anything else. `ssh -Q kex` lists supported names. **[V]**
- Server: `sshd_config` has the same `KexAlgorithms` option. **[U]** exact text not re-fetched here, but the 10.6 note references server-side algorithm choice and `WarnWeakCrypto`.
- The OpenSSH `ssh_config` page does not describe a "require PQ" switch beyond restricting `KexAlgorithms`. **[V]**

Practical reading for server compatibility: an OpenSSH 9.9 to 10.x server offers ML-KEM hybrid by default; 9.0 to 9.8 offers only sntrup761 (a client restricted to `mlkem768x25519-sha256` alone would fail against these); older than 9.0 offers neither by default. Distribution packages often lag upstream, so the packaged version matters, not the upstream version. **[U]** for specific distributions.

## Other common servers and libraries

Only items with a primary source I read are marked verified. Everything else is unverified and needs a check against the target product before relying on it.

| Product | Status |
|---|---|
| Dropbear | 2025.87 (2025-03-05) added post-quantum key exchange: `sntrup761` and ML-KEM (via libcrux); `default_options.h` enables `DROPBEAR_SNTRUP761` and `DROPBEAR_MLKEM768` by default. The changelog notes code-size cost. Later (2026.95, 2026-12-09) states Dropbear uses hybrid PQC when peers support it. **[V]** (Dropbear `CHANGES`, `src/default_options.h`) |
| libssh | 0.12.0 (2026-02-10) added hybrid KEX: `sntrup761x25519-sha512` (+`@openssh.com`), `mlkem768nistp256-sha256`, `mlkem768x25519-sha256`, `mlkem1024nistp384-sha384` (the last only with OpenSSL 3.5+ or libgcrypt). **[V]** (libssh `CHANGELOG`). Whether these are in the default order is **[U]**. |
| Go `golang.org/x/crypto/ssh` (used by many Go SFTP servers) | Defines `KeyExchangeMLKEM768X25519 = "mlkem768x25519-sha256"` and lists it in default preferences; the Go 1.24 build tag was removed 2025-08-24. **[V]** (`ssh/common.go`, commit "ssh: remove Go 1.24 build tag for ML-KEM kex"). Exact first x/crypto tag **[U]**. |
| Windows OpenSSH (Win32-OpenSSH) | Follows upstream OpenSSH with a lag. **[U]** not checked; verify the bundled version with `ssh -V` / `ssh -Q kex`. |
| Bitvise SSH Server, Tectia, Serv-U, CrushFTP, ProFTPD `mod_sftp`, Apache MINA SSHD, Paramiko, libssh2, wolfSSH, cloud-managed SFTP services | **[U]** not researched. A quick search of ProFTPD's changelog found no PQ mention (weak evidence only). Treat as classical-only until confirmed from the vendor's documentation or a live `ssh -vv` / `ssh-keyscan`-style probe of the target. |

A reliable way to determine what a specific server offers is to inspect its KEXINIT: `ssh -vv -o KexAlgorithms=<name> host` (the server's list appears in the debug output), or `nmap --script ssh2-enum-algos`. **[U]** not run here, since no target was in scope.

## What it would take: a russh client that prefers or insists on a hybrid exchange

1. Use russh 0.66.0 or later (0.66.1 is current). No russh code changes are needed; no open upstream work blocks this. **[V]**
2. Prefer: do nothing for ML-KEM (already first in the default list). Optionally verify with a test or log through `kex_done`.
3. Insist: set `client::Config::preferred = Preferred::POST_QUANTUM` (or a minimal custom list of just `mlkem768x25519-sha256` plus extension markers for the most interoperable form). A server with no common hybrid then causes a connection error (`NoCommonAlgo`) rather than a silent downgrade. **[V]**
4. Make the policy explicit and user-visible: a default of "prefer" (warn on classical, like OpenSSH 10.1's `WarnWeakCrypto`) with an opt-in "require" setting is the usual compromise, because some SFTP servers (older OpenSSH, embedded, appliance, many hosted services) are classical-only. A hard default of "require" will fail against those. **[U]** (design recommendation, not a sourced fact)
5. Add a `kex_done` allowlist check and a test (integration-style, russh ships `tests/test_mlkem_kex.rs` as a model) asserting both outcomes: negotiates ML-KEM against a PQ-capable server; fails against a classical-only one.
6. Decide on sntrup: only needed to reach OpenSSH 9.0 to 9.8 servers; costs a non-default feature with a pre-release pinned dependency (`sntrup-kem =0.1.0-rc.0`). **[V]** facts; the decision is a judgment call.
7. Dependency hygiene: the ML-KEM implementation is the `ml-kem` crate (0.3), pure Rust, and the default crypto backend is `aws-lc-rs`. Pin and audit as for any crypto dependency. **[V]** versions from `Cargo.toml`.

## Open questions

- Does a `kex_done` error reliably abort before authentication data is sent? (Test.)
- Do rekeys re-run negotiation with the same restricted list? (Test; believed yes.)
- Which PQ hybrids do the specific SFTP servers the tool must talk to offer? (Probe the real targets.)
- Interop of the RFC 10042 NIST-curve hybrids with a non-russh implementation.
- Server-side `KexAlgorithms` semantics in `sshd_config` were not re-fetched.

## Sources

- russh crate and releases: <https://crates.io/crates/russh> (tarballs 0.54.1 to 0.66.1); source <https://github.com/Eugeny/russh>, files `russh/src/negotiation.rs`, `russh/src/kex/mod.rs`, `russh/src/kex/hybrid_mlkem.rs`, `russh/src/kex/hybrid_mlkem_nistp.rs`, `russh/src/kex/hybrid_sntrup.rs`, `russh/src/client/mod.rs`, `russh/Cargo.toml`; issues #494, #626, #778, #824, PR #843.
- OpenSSH release notes: <https://www.openssh.com/releasenotes.html>; PQ page: <https://openssh.com/pq.html>; `ssh_config(5)`: <https://man.openbsd.org/ssh_config>.
- Dropbear: `CHANGES` and `src/default_options.h` in <https://github.com/mkj/dropbear>.
- libssh: `CHANGELOG` in the libssh mirror at <https://gitlab.com/libssh/libssh-mirror>.
- Go: `ssh/common.go` and commit history in <https://github.com/golang/crypto>.
- Standards cited by those sources and not independently fetched here **[U]**: RFC 10042 (NIST-curve ML-KEM hybrids), the ML-KEM/X25519 hybrid Internet-Draft referenced by OpenSSH 9.9's notes (`draft-kampanakis-curdle-ssh-pq-ke-03`), FIPS 203.
