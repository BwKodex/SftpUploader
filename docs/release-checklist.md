# Release checklist

A release is CalVer `vYYYY.M.MICRO` (month unpadded, MICRO counts releases in the month from 0). The release workflow (`.github/workflows/release.yml`) builds everything and leaves a **draft** GitHub Release; a human publishes it once this checklist is signed off for every OS that ships. Copy the list into the release's tracking issue and tick it there.

## 1. Prepare

- [ ] `version` in `[workspace.package]` of `Cargo.toml` is the new version (the only place it is set; `--version`, the Manifest `toolVersion` and the app version follow).
- [ ] `CHANGELOG.md` has a section for the version.
- [ ] The commit is on `main`, and every pull-request CI job is green on every OS leg (format, clippy, default tier on Linux, macOS and Windows, front end, container tier, `cargo deny`).
- [ ] Optional rehearsal: run the release workflow by hand (Actions, Release, Run workflow) on the commit. A manual run builds and tests everything but creates no release.
- [ ] Tag and push: `git tag -a vYYYY.M.MICRO -m vYYYY.M.MICRO && git push origin vYYYY.M.MICRO`.

## 2. Release blockers (automated)

- [ ] The release workflow is green: version check (tag equals the workspace version; CLI, app and Manifest versions agree), clean dependency audit (`cargo deny check`), the scale tier and the 4 GiB proofs (Zip64 Archive and 4 GiB streamed hash against the container server), every CLI and GUI build.
- [ ] The draft release lists: four CLI archives, the NSIS installer, the `.dmg`, the AppImage and the `.deb`, `SHA256SUMS`, `THIRD-PARTY-LICENSES.html`, `sftpuploader.cdx.json` (CycloneDX SBOM).
- [ ] Downloaded files match: `sha256sum -c SHA256SUMS --ignore-missing` (or `shasum -a 256 -c`), and `gh attestation verify <file> --repo BwKodex/SftpUploader` passes for at least one file per OS.

## 3. Every OS

- [ ] `sftpuploader --version` prints the release version, the app's Help page shows it, and a Manifest from a test Run carries it as `toolVersion` (CLI archive and GUI from the same draft).
- [ ] A small Run against a test server succeeds from the CLI and from the GUI; the Manifest validates against `docs/manifest.schema.json`.
- [ ] Secret Store: `--set-secret` then `--list-secrets` works, and the store and its key file are readable only by the account (the key derivation reads the machine ID: `/etc/machine-id` on Linux, `IOPlatformUUID` on macOS, `MachineGuid` on Windows; check it is read without elevated rights and stays the same after a reboot).
- [ ] Data Directory group access with a second account: `--init-data-dir` as an administrator, then a Run as a second ordinary account in the group on the same Data Directory, and the Run Lock refuses a parallel Run from the first account.
- [ ] Encrypted ed25519 private key (OpenSSH format, passphrase in the Secret Store) against a real SFTP server.
- [ ] A Run with an S3 Source against a second S3-compatible server (not the MinIO of the container tier).

## 4. macOS (real Mac, Apple Silicon)

Do this on macOS Sequoia (15) or later **and** on one older version (macOS 14). Download through a browser so the files get the quarantine flag.

- [ ] App: open the `.dmg`, copy SftpUploader to Applications, open it: blocked. System Settings, Privacy & Security, **Open Anyway**, password, **Open**: the app starts; later launches open directly. `codesign -dv /Applications/SftpUploader.app` shows `Signature=adhoc`.
- [ ] On macOS 14: Control-click, Open also works.
- [ ] CLI: extract the archive, run `./sftpuploader --version` in Terminal. Note whether it is blocked; then check both remedies: `xattr -d com.apple.quarantine sftpuploader`, and Privacy & Security, **Open Anyway**. Check that `curl -LO` or `gh release download` downloads run without a prompt.
- [ ] Update `docs/first-launch.md` if anything differs (drop the unverified wording once confirmed).
- [ ] Scheduler samples: `sftpuploader print-scheduler-sample launchd > io.github.bwkodex.sftpuploader.plist`, `plutil -lint` it, install with `launchctl bootstrap gui/$(id -u) <plist>` (after adjusting paths), see one Run, `launchctl bootout`. Same for `print-scheduler-sample wrapper` (`sftpuploader-run.sh`).

## 5. Windows (clean Windows 11 x64, no developer tools)

- [ ] SmartScreen: download the installer and the CLI zip through a browser. "Windows protected your PC" appears; **More info** shows an unknown publisher; **Run anyway** works. Text matches `docs/first-launch.md`.
The installer asks whether to install for the current user (the default choice, under `%LOCALAPPDATA%\Programs`) or for all users (Program Files). Tauri's NSIS "both" mode asks for administrator approval in either case.

- [ ] NSIS install per user: install, launch from the Start menu, run, uninstall from Settings, Apps; nothing left under `%LOCALAPPDATA%\Programs`.
- [ ] NSIS install per machine: install into Program Files, launch as a second user, run, uninstall.
- [ ] Neither install creates the Data Directory.
- [ ] Scheduler: `sftpuploader print-scheduler-sample task-scheduler > sftpuploader-task.xml`, import with `schtasks /Create /TN SftpUploader /XML sftpuploader-task.xml` (try both a UTF-8 and a UTF-16 save), run it once, delete it. Run the PowerShell wrapper `sftpuploader-run.ps1` from `print-scheduler-sample wrapper`.

## 6. Linux (clean desktop distribution, for example the current Ubuntu LTS)

- [ ] AppImage: `chmod +x`, start, run, quit.
- [ ] `.deb`: `sudo apt install ./SftpUploader_<version>_amd64.deb`, start from the menu, run, `sudo apt remove sftp-uploader` (or the package name the `.deb` shows).
- [ ] Static CLI: `file sftpuploader` says statically linked (x64 and arm64); `--version` runs on x64 (and on an arm64 machine if one is available).
- [ ] Scheduler samples: `systemd-analyze verify` on `sftpuploader.service` and `sftpuploader.timer` (from `print-scheduler-sample systemd`), enable the timer and see one Run; install the cron line from `print-scheduler-sample cron` with `crontab` and see one Run; `sh -n` on `sftpuploader-run.sh`.

## 7. Publish

- [ ] Paste the `CHANGELOG.md` section into the draft's notes.
- [ ] Publish the draft release.
- [ ] Close the release tracking issue with this list ticked.
