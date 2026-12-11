# First launch

SftpUploader release builds are not signed with an Apple Developer ID or a Windows code-signing certificate, and the macOS builds are not notarized. The operating system therefore warns the first time you open them. Only follow these steps for files downloaded from the project's GitHub Releases page, and check them first:

```sh
sha256sum -c SHA256SUMS --ignore-missing      # or: shasum -a 256 -c SHA256SUMS
gh attestation verify <file> --repo BwKodex/SftpUploader
```

## macOS

The app and the command-line binary are ad-hoc signed, which Apple Silicon needs to run them at all, but Gatekeeper still reports that it cannot verify the developer.

### App (`.dmg`)

1. Copy SftpUploader from the disk image to Applications and open it once. macOS blocks it; close the warning.
2. Open System Settings, Privacy & Security, and scroll to Security. Click **Open Anyway** next to the message about SftpUploader. The button is there for about an hour after the blocked attempt.
3. Enter your login password, then click **Open** in the repeated warning.

Later launches open normally. On macOS 14 and earlier you can also Control-click the app, choose Open, and confirm.

### Command-line binary

macOS only checks files that carry the quarantine flag, which a web browser sets on downloads and passes on to the files it extracts. A binary fetched with `curl` or `gh release download` usually has no flag and runs without a prompt.

If the browser-downloaded binary is blocked when you run it in Terminal, either:

- remove the quarantine flag: `xattr -d com.apple.quarantine /usr/local/bin/sftpuploader`, or
- run it once, then approve it under System Settings, Privacy & Security, **Open Anyway**, as for the app.

## Windows

Microsoft Defender SmartScreen may show "Windows protected your PC" for the installer or for `sftpuploader.exe`.

1. Click **More info**.
2. Check that the publisher is shown as unknown and the file name is the one you downloaded.
3. Click **Run anyway**.

SmartScreen asks once per downloaded file. Unblocking the file in its Properties dialog (General, **Unblock**) before the first run has the same effect.

## Linux

No extra step. Make the downloaded binary or AppImage executable (`chmod +x`) if the archive did not keep the flag.

## After the first launch

- Create the shared Data Directory once, as an administrator: `sftpuploader --init-data-dir`.
- To run uploads on a schedule, see [scheduling.md](scheduling.md).
