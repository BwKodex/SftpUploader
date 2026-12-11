# SftpUploader: wrapper script sample (Windows PowerShell). See docs/scheduling.md.
# Save as sftpuploader-run.ps1 and point the "SftpUploader" task at
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File <path>\sftpuploader-run.ps1
# when a Run needs a prepared environment. Extra arguments are passed on
# (for example --source <name>).
$ErrorActionPreference = 'Stop'

$Bin = if ($env:SFTPUPLOADER_BIN) { $env:SFTPUPLOADER_BIN } else { 'C:\Program Files\SftpUploader\sftpuploader.exe' }

# Secrets: the environment wins over the Secret Store; a _FILE variable names
# a file that holds the value. Uncomment to use one:
#$env:SFTPUPLOADER_SFTP_PASSWORD_FILE = 'C:\ProgramData\SftpUploader\secrets\sftp-password'

# Uses the default Data Directory; set one here to use another:
$Extra = @($args)
#$Extra = @('--data-dir', 'D:\SftpUploader') + $Extra

& $Bin --headless @Extra | Out-Null
$status = $LASTEXITCODE

if ($status -eq 4) {
    # Another Run held the run lock: skip this start quietly.
    $status = 0
} elseif ($status -ne 0) {
    Write-Error "sftpuploader-run: Run ended with exit code $status (see the log file)" -ErrorAction Continue
}
exit $status
