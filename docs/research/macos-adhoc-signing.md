# macOS ad-hoc signing: first-launch behaviour for a Tauri 2 app and a CLI binary

Research for issue #3 (part of #1). Scope: an app/DMG and a standalone CLI binary, ad-hoc signed (identity `-`), not Developer ID signed, not notarized, downloaded and opened on another Mac.

Confidence legend: **[Primary]** quoted from Apple or Tauri docs/source; **[Unverified]** widely reported behaviour I could not confirm in a primary page; verify on a real machine before putting it in user docs.

## Summary

- Ad-hoc signing gives the binary a valid (but identity-less) signature. It does not make Gatekeeper trust it. Downloaded, quarantined, ad-hoc-signed software is still treated as "not from an identified developer / not notarized".
- On macOS Sequoia (15) and later, Control-click / right-click > Open no longer overrides Gatekeeper for such software. The recipient must try to open it, then approve it in System Settings > Privacy & Security > Open Anyway (needs the login password). [Primary]
- Stripping the quarantine attribute (`xattr -d com.apple.quarantine`) is the alternative: Gatekeeper only checks quarantined files. [Primary for the "only checks quarantined" fact (Apple TN2206); the xattr recipe itself is [Unverified] in primary docs.]
- Ad-hoc signing matters mainly on Apple Silicon, where Tauri's docs say code-signing is required for all apps from the Internet; and it avoids the "app is broken" style error for downloads. [Primary: Tauri]

## What Gatekeeper does

- Gatekeeper checks software downloaded from outside the App Store for being from an identified developer, notarized, and unaltered. Default policy is signed by the App Store or a registered developer. (Apple Platform Security: https://support.apple.com/guide/security/gatekeeper-and-runtime-protection-sec5599b66df/web) [Primary]
- "Gatekeeper only checks quarantined files the first time they're opened." Default `spctl` policy accepts only Developer ID or Mac App Store signatures. (Apple TN2206: https://developer.apple.com/library/archive/technotes/tn2206/_index.html; archived 2016 doc, so treat details as dated) [Primary]
- Apple: "Running software that hasn't been signed and notarized might expose your computer and personal information to malware." (https://support.apple.com/en-us/102445) [Primary]

An ad-hoc signature has no certificate chain, so it satisfies neither "identified developer" nor notarization.

## What the recipient must do

### macOS Sequoia (15) and later (Apple Silicon and Intel)

Apple, 6 Aug 2024: "In macOS Sequoia, users will no longer be able to Control-click to override Gatekeeper when opening software that isn't signed correctly or notarized. They'll need to visit System Settings > Privacy & Security to review security information for software before allowing it to run." (https://developer.apple.com/news/?id=saqachfa) [Primary]

Steps (Apple: https://support.apple.com/en-us/102445 and https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unidentified-developer-mh40616/mac) [Primary]:
1. Try to open the app once (it is blocked).
2. System Settings > Privacy & Security, scroll to Security, click **Open Anyway**. Apple notes the button is available for about an hour after the attempt.
3. Enter the login password, then click **Open** in the repeated prompt.

Reportedly, after approval, later launches work normally. [Unverified, secondary press coverage]

### macOS 14 and earlier

Right-click (Control-click) > Open historically offered an Open button in the warning dialog. The Apple pages fetched do not describe this; I did not find a primary source. [Unverified] The Privacy & Security > Open Anyway route above also exists on these versions.

### Terminal alternative

`xattr -d com.apple.quarantine <path>` (or `xattr -dr` on an .app bundle) removes the quarantine flag so Gatekeeper does not check the file. Consistent with the TN2206 statement above, but the command is not in the Apple pages I fetched. [Unverified]

## Apple Silicon vs Intel

- Tauri docs: ad-hoc signing "is useful on ARM (Apple Silicon) devices, where code-signing is required for all apps from the Internet." (https://v2.tauri.app/distribute/sign/macos/) [Primary: Tauri]
- I could not fetch an Apple page stating the arm64 signature requirement. Commonly stated: arm64 binaries must carry at least an ad-hoc signature to run, and the linker adds one automatically (`linker-signed`). [Unverified]
- Tauri: "Ad-hoc code signing does not prevent MacOS from requiring users to whitelist the installation in their Privacy & Security settings." On a free developer account the app "will still show up as not verified when opening the app." [Primary: Tauri]
- So the recipient steps are the same on both architectures; the difference is that an unsigned arm64 app may fail outright (a "damaged"/broken style error) rather than just prompting. Intel is lenient about unsigned code, but Gatekeeper prompts are identical.

## How Tauri 2 ad-hoc signs

- Config: `bundle.macOS.signingIdentity` = `"-"` (Tauri: "provide the pseudo-identity `-`"). Config reference describes `signingIdentity` as "Identity to use for code signing" and `hardenedRuntime` (default `true`) as "Whether the codesign should enable hardened runtime (for executables)". (https://v2.tauri.app/reference/config/) [Primary]
- Source (tauri-macos-sign `keychain.rs`, `dev` branch): `with_signing_identity` stores the string as-is; `sign` builds `codesign --force -s <identity> [--options runtime] [--keychain <path>] [--entitlements <file>] <path>`. No special case for `-` and no `--timestamp`. With no identity and no `APPLE_CERTIFICATE`, no keychain is created. (https://github.com/tauri-apps/tauri/blob/dev/crates/tauri-macos-sign/src/keychain.rs, `crates/tauri-bundler/src/bundle/macos/sign.rs`) [Primary: source, as of fetch date; re-check against the pinned Tauri version]
- `codesign` itself: identity `-` means ad-hoc, "does not use an identity at all, and identifies exactly one instance of code" with "significant restrictions" (ss64 mirror of man page; secondary, check `man codesign`).
- Hardened runtime is on by default and is applied to the app's executables; it is not needed for ad-hoc distribution and can be left as is.
- The DMG is not itself notarized or signed identity-wise by this path; the quarantine flag is applied to the downloaded .dmg and propagates to the app copied out of it (propagation [Unverified]).

## CLI binary: bare vs archive

- A bare Mach-O CLI can be ad-hoc signed with `codesign --force -s - <binary>`. Single-file executables carry the signature inside the Mach-O (`LC_CODE_SIGNATURE`), with no resource envelope. (TN2206) [Primary]
- For non-Mach-O files (scripts), signatures live in extended attributes and are lost if the xattrs are dropped. (TN2206) [Primary] Not relevant for a compiled binary.
- TN2206 says signed disk images or installer packages are preferred for distribution and ZIP "may also be used, but this is discouraged" [Primary], but that is about Developer ID distribution.
- Quarantine is the practical difference: Gatekeeper only checks quarantined files. A file is quarantined when a quarantine-aware app (e.g. a browser) downloads it, and archive extraction by Archive Utility propagates the flag to the contents. Files fetched with `curl`/`wget`/`scp`/`gh release download` generally get no quarantine flag and so typically run without a prompt (provided an ad-hoc signature is present on arm64). [Unverified: no primary page found for the quarantine-aware/curl behaviour]
- Quarantined bare binary run from Terminal: reportedly blocked with a "cannot be opened because the developer cannot be verified" dialog, resolved via Privacy & Security > Open Anyway or `xattr -d`. [Unverified]
- Practical upshot: an archive (`.tar.gz`/`.zip`) is preferable to a bare file for browser downloads because it preserves the executable bit and keeps the signature intact; it does not avoid Gatekeeper. Ship a one-liner install via `curl` as the lowest-friction path if that is acceptable.

## Suggested wording for the docs

> **macOS first launch.** These builds are not signed with an Apple Developer ID and are not notarized, so macOS will warn that it cannot verify the app.
> - **App:** open it once and dismiss the warning. Then go to System Settings > Privacy & Security, scroll to Security, click **Open Anyway**, and enter your password. (On macOS 14 and earlier you can also right-click the app and choose Open.)
> - **Command-line tool:** if downloaded through a browser, macOS may block it. Run `xattr -d com.apple.quarantine /path/to/tool`, or approve it under Privacy & Security > Open Anyway after the first blocked attempt.
> - Only do this for downloads from the official release page.

## Open items to verify on real machines

1. Control-click > Open on macOS 14 or earlier with an ad-hoc-signed app.
2. Whether a browser-downloaded, extracted bare CLI is blocked when run from Terminal on current macOS, and whether `xattr -d` suffices.
3. Behaviour of an arm64 binary with the signature removed (confirm the "must be signed" requirement from an Apple source).
4. Whether files fetched via `curl` or `gh` skip quarantine.
