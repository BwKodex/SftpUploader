# SFTP compatibility

What the SFTP adapter does beyond what `russh` / `russh-sftp` provide, how
it was proven, and what is still owed. The container suite
(`cargo nextest run --features container-tests -E 'binary(~container)'`)
runs every behaviour below against a digest-pinned OpenSSH 10.3 server.

## Private keys (`sftp.auth_method = "private_key"`)

The key file is `sftp.private_key_path`; its passphrase, if any, is the
Secret `SFTPUPLOADER_SFTP_KEY_PASSPHRASE`.

| Format | Proven |
|---|---|
| OpenSSH ed25519, with and without passphrase | container (`ssh-keygen`) |
| OpenSSH RSA 3072, with and without passphrase | container (`ssh-keygen`) |
| Legacy PEM RSA (`BEGIN RSA PRIVATE KEY`), unencrypted and AES-128-CBC | container (`ssh-keygen -m PEM`) |
| Legacy PEM RSA with DES-EDE3-CBC, AES-192-CBC, AES-256-CBC | default tier and container (OpenSSL 3 `-traditional` fixtures) |
| PKCS#8, PuTTY PPK | handled by `russh`, not separately tested |

RSA keys sign with `rsa-sha2-512` / `rsa-sha2-256` (whatever the server
advertises), never SHA-1. A legacy PEM key with any other cipher is refused
with a hint to convert it (`ssh-keygen -p -f <key>`). A missing passphrase
names the Secret to set; a wrong one says so.

## Host-key pins (`sftp.host_key_fingerprint`)

Accepted forms: `SHA256:<base64>` (padding optional), `MD5:aa:bb:...` and
the bare legacy `aa:bb:...`, case-insensitive. The MD5 form is computed
over the key's SSH wire encoding, exactly as `ssh-keygen -l -E md5` prints
it. On a mismatch the error names the fingerprint the server presents, in
the pin's own form.

## Rename without `posix-rename@openssh.com`

`.part` files are published with `posix-rename@openssh.com` (atomic
replace). When the server does not advertise it, or answers
`OP_UNSUPPORTED`, the adapter falls back to a plain SFTP RENAME; if that
fails because the target exists, it REMOVEs the target and renames again.
The fallback is not atomic: for a moment the final name is missing (it is
never partial). A server that refuses the REMOVE leaves the `.part` file
and the old object in place, and the file fails.

Directories are created one level at a time; an existing directory is
accepted (OpenSSH answers MKDIR on one with a generic failure, so only the
last level is checked, by STAT when allowed).

## Write-only Access and Verification

`upload.verify_after_upload` checks the written object (the `.part`
before the rename) at one level:

- `size`: STAT and compare the size.
- `hash`: run `upload.verify_command` on the server over SSH (`{path}`
  is replaced by the single-quoted path; default `sha256sum -- {path}`),
  within `upload.verify_timeout_seconds`; the first word of the output is
  the SHA-256.
- `read_back`: read the object back and hash it locally.

A mismatch fails the file (the `.part` is removed when possible).
`upload.verify_remote` applies the same check to files the Upload State
says are unchanged; one that no longer matches is uploaded again.

`sftp.remote_access` decides what happens when the server cannot be read:

- `write_only`: no verification at all (one warning per Run); the upload
  path issues only MKDIR, OPEN, WRITE, CLOSE and the rename.
- `auto` (default): verification is tried; the first refusal (permission
  denied, no command channel, a verify command that cannot hash the file)
  turns the Destination write-only for the rest of the Run, with one
  warning. The file is accepted unverified.
- `read_write`: a file that cannot be verified fails.

The container suite emulates a write-only account: the upload root is
mode `0300`, `internal-sftp` runs with `-u 0477` (directories `0300`, files
`0200`) and `-P read,readdir,opendir,stat,lstat,fstat,remove`. Uploads
complete at every level with `write_only` and with `auto`, and `read_write`
fails them with "cannot verify".

## Live-server check (owed)

The spec asks for one run against real servers before the SFTP adapter is
accepted (spike S01). It needs credentials only an operator has, so it was
not done by the implementation ticket. To do, and to record here (generic
wording: server product and version, not host names):

1. A real write-only account: an upload Run with `remote_access = "auto"`
   and `verify_after_upload = "size"`. Expect success with one write-only
   warning. Note which requests the server refuses and with which status
   (permission denied vs. failure), and whether it allows replacing an
   existing object by rename.
2. The same account with `remote_access = "write_only"` at each level.
3. A server without `posix-rename@openssh.com` (if one is available):
   a second Run over a changed file replaces it.
4. An encrypted ed25519 key and a legacy PEM RSA key (DES-EDE3-CBC or
   AES-256-CBC) against a real server.
5. An MD5 pin copied from the server operator's documentation.

Findings: none yet.
