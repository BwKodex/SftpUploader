# Scheduling uploads

SftpUploader has no background service. To upload on a schedule, let the operating system's scheduler start a Headless Run:

```sh
sftpuploader --headless
```

The binary carries ready-made samples for each scheduler. Print one, save it, adjust the paths and the account, then install it as described below and in the sample's own comments.

| Scheduler | Command | Saves as |
|---|---|---|
| systemd (Linux) | `sftpuploader print-scheduler-sample systemd` | `sftpuploader.service` and `sftpuploader.timer` |
| cron (Linux, macOS) | `sftpuploader print-scheduler-sample cron` | lines for `crontab -e` |
| launchd (macOS) | `sftpuploader print-scheduler-sample launchd` | `io.github.bwkodex.sftpuploader.plist` |
| Task Scheduler (Windows) | `sftpuploader print-scheduler-sample task-scheduler` | a task named `SftpUploader` |
| Wrapper scripts | `sftpuploader print-scheduler-sample wrapper` | `sftpuploader-run.sh` and `sftpuploader-run.ps1` |

Samples that hold more than one file separate them with a line `# ---- save as <name> ----`; save each part under that name. Every sample starts a Run at 02:00 each day and expects the binary at `/usr/local/bin/sftpuploader` (`C:\Program Files\SftpUploader\sftpuploader.exe` on Windows).

## Before the first scheduled Run

1. **Data Directory.** An administrator creates it once with `sftpuploader --init-data-dir`. The account the scheduler uses must be in its group, so its Runs share the run lock, Upload State and Run History with everyone else. Without `--data-dir` a Run uses the default directory (`/var/lib/sftpuploader`, `/Users/Shared/SftpUploader`, `%ProgramData%\SftpUploader`).
2. **Configuration.** Check it as the scheduler's account: `sftpuploader --validate-config`. Personal Sources and User Overrides belong to one account: a Run started by the scheduler under another account does not see them. Put what the schedule needs in the Machine Config.
3. **Secrets.** The Secret Store is per account. Either store the secrets as the scheduler's account (`sftpuploader --set-secret <name>`), or give them through the environment, which wins over the Secret Store. Each variable also has a `_FILE` form naming a file that holds the value, for example `SFTPUPLOADER_SFTP_PASSWORD_FILE`. Keep such files readable by that account only.
4. **Host key.** A scheduled Run cannot answer the host-key prompt. Connect once interactively, or set `sftp.host_key_fingerprint`, and test with `sftpuploader --check-connection`.

## Installing each sample

### systemd

```sh
sftpuploader print-scheduler-sample systemd
# save the two parts to /etc/systemd/system/, then:
sudo systemd-analyze verify /etc/systemd/system/sftpuploader.service /etc/systemd/system/sftpuploader.timer
sudo systemctl daemon-reload
sudo systemctl enable --now sftpuploader.timer
systemctl list-timers sftpuploader.timer
```

### cron

```sh
sftpuploader print-scheduler-sample cron
crontab -e        # as the scheduler's account; paste the lines
```

### launchd

```sh
sftpuploader print-scheduler-sample launchd > io.github.bwkodex.sftpuploader.plist
plutil -lint io.github.bwkodex.sftpuploader.plist
sudo cp io.github.bwkodex.sftpuploader.plist /Library/LaunchDaemons/
sudo launchctl bootstrap system /Library/LaunchDaemons/io.github.bwkodex.sftpuploader.plist
sudo launchctl print system/io.github.bwkodex.sftpuploader
```

Set `UserName` in the plist to the scheduler's account first.

### Task Scheduler

From an elevated Command Prompt or PowerShell:

```bat
sftpuploader print-scheduler-sample task-scheduler > sftpuploader-task.xml
schtasks /Create /TN SftpUploader /XML sftpuploader-task.xml /RU <account> /RP *
schtasks /Query /TN SftpUploader /V
```

The file has no encoding declaration, so it imports whether the shell saved it as UTF-8 or UTF-16.

### Wrapper scripts

Use a wrapper when a Run needs a prepared environment (secrets from files, another Data Directory, extra flags). Point the scheduler at the wrapper instead of the binary. Both wrappers discard the summary line, treat exit code 4 as a skipped start, and report other failures on stderr.

```sh
sftpuploader print-scheduler-sample wrapper
```

## Exit codes and logs

| Code | Meaning for a scheduled Run |
|---|---|
| 0 | OK |
| 1 | Some files or Archives failed; they are retried on the next Run |
| 2 | Configuration or environment error: fix it before the next start |
| 3 | Connect or authentication failed |
| 4 | Another Run held the run lock; this start was skipped |
| 70 | Internal error |
| 130 | Cancelled |

The summary line goes to stdout; the log goes to stderr and to the account's log folder (`~/.local/state/sftpuploader/logs`, `~/Library/Logs/SftpUploader`, `%LOCALAPPDATA%\SftpUploader\logs`). Scheduled Runs appear in Run History in the GUI, the terminal UI and `sftpuploader --list-runs`.
