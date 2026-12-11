#!/bin/sh
# SftpUploader: wrapper script sample (Linux and macOS). See docs/scheduling.md.
# Save as /usr/local/bin/sftpuploader-run.sh, chmod 755, and point cron,
# systemd or launchd at it instead of the binary when a Run needs a prepared
# environment. Extra arguments are passed on (for example --source <name>).
set -u

SFTPUPLOADER_BIN=${SFTPUPLOADER_BIN:-/usr/local/bin/sftpuploader}

# Secrets: the environment wins over the Secret Store; a _FILE variable names
# a file that holds the value. Uncomment to use one:
#export SFTPUPLOADER_SFTP_PASSWORD_FILE=/etc/sftpuploader/sftp-password
#export SFTPUPLOADER_SFTP_KEY_PASSPHRASE_FILE=/etc/sftpuploader/key-passphrase

# Uses the default Data Directory; set one here to use another:
#set -- --data-dir /srv/sftpuploader "$@"

"$SFTPUPLOADER_BIN" --headless "$@" >/dev/null
status=$?

case $status in
    0) ;;
    4)
        # Another Run held the run lock: skip this start quietly.
        status=0
        ;;
    *)
        echo "sftpuploader-run: Run ended with exit code $status (see the log file)" >&2
        ;;
esac
exit "$status"
