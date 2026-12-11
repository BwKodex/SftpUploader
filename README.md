# SftpUploader

A cross-platform tool that scans Sources (local directories or S3-compatible buckets), hashes their files, optionally packs some of them into Archives, and uploads the result to an SFTP server together with a Manifest that lets consumers check what arrived.

It comes as two artifacts built from one engine:

- **`sftpuploader`**, a single command-line binary: headless Runs for schedulers, a terminal UI (`--tui`) and maintenance subcommands.
- **SftpUploader**, a desktop app (Windows, macOS, Linux).

## Download

Release builds are on the GitHub Releases page:

| Artifact | Files |
| --- | --- |
| Command line, Linux x64 / arm64 (static) | `sftpuploader-<version>-linux-x64.tar.gz`, `sftpuploader-<version>-linux-arm64.tar.gz` |
| Command line, macOS Apple Silicon | `sftpuploader-<version>-macos-arm64.tar.gz` |
| Command line, Windows x64 | `sftpuploader-<version>-windows-x64.zip` |
| Desktop app, Windows x64 | `SftpUploader_<version>_x64-setup.exe` (installs per user by default) |
| Desktop app, macOS Apple Silicon | `SftpUploader_<version>_aarch64.dmg` |
| Desktop app, Linux x64 | `SftpUploader_<version>_amd64.AppImage`, `SftpUploader_<version>_amd64.deb` |

Every release also carries `SHA256SUMS`, a third-party licence file and a CycloneDX SBOM; each file has a GitHub build attestation. The builds are not signed with an Apple Developer ID or a Windows certificate: see [docs/first-launch.md](docs/first-launch.md) before the first launch.

Versions are CalVer `YYYY.M.MICRO` (for example `2026.12.0`). `sftpuploader --version`, the app's Help page and the `toolVersion` of every Manifest show the same version.

## Getting started

```sh
sftpuploader --init-data-dir          # once, as an administrator: the shared Data Directory
sftpuploader --validate-config        # check config.toml
sftpuploader --set-secret <name>      # store a password or key passphrase
sftpuploader --headless --dry-run     # see what a Run would do
sftpuploader --headless               # upload
sftpuploader --tui                    # the terminal UI
```

## Documentation

- [docs/first-launch.md](docs/first-launch.md): first launch on macOS and Windows, checking downloads.
- [docs/scheduling.md](docs/scheduling.md): running uploads from systemd, cron, launchd or the Windows Task Scheduler (`sftpuploader print-scheduler-sample <kind>`).
- [docs/manifest.schema.json](docs/manifest.schema.json): the Manifest format.
- [docs/sftp-compatibility.md](docs/sftp-compatibility.md): SFTP server compatibility notes.
- [docs/release-checklist.md](docs/release-checklist.md): how a release is built and signed off.
- [GLOSSARY.md](GLOSSARY.md): the project's vocabulary.

## Building from source

Needs the Rust toolchain pinned in `rust-toolchain.toml` (rustup installs it) and, for the desktop app, Node (version in `gui/.nvmrc`) plus the [Tauri system prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
cargo build --locked --release -p sftpuploader-cli     # target/release/sftpuploader
cargo test --locked                                     # default test tier

cd gui && npm ci && npm run icons                       # desktop app
cd ../src-tauri && npx tauri build                      # installers in target/release/bundle
```

## Licence

MIT, see [LICENSE](LICENSE). Third-party licences ship with each release.
