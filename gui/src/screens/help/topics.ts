// The Help topics: an in-app overview plus the user documentation in docs/
// (one source for the CLI archive and the app).
import firstLaunch from "../../../../docs/first-launch.md?raw";
import scheduling from "../../../../docs/scheduling.md?raw";
import sftpCompatibility from "../../../../docs/sftp-compatibility.md?raw";

export interface Topic {
  title: string;
  markdown: string;
}

const overview = `# Using SftpUploader

SftpUploader uploads the files of each configured Source to one SFTP server (the Destination), packing them into Archives where the Source's rules say so, and writes a Manifest per Source.

## Upload

- **Upload now** runs the checked Sources. Unchanged files are skipped; the file table shows every Source and Archive, expandable to its files.
- **Dry Run** scans and plans the checked Sources without connecting or changing anything. **View plan** shows its Plan Summary: masked shapes and counts only, safe to share.
- Only one Run at a time per Data Directory: a Run that finds another one holding the run lock ends with exit code 4.

## Unknown host key

The first time a Run connects to a server with no \`sftp.host_key_fingerprint\` configured, the app asks whether to trust the host key the server presents. Compare the fingerprint with the one the server administrator gives you. **Trust and continue** saves it as your \`sftp.host_key_fingerprint\`; later Runs check the server against it and refuse a different key. **Reject** stops the Run with exit code 3. A Dry Run never connects and never asks. Scheduled (headless) Runs never ask: configure the fingerprint for them.

## History

History lists every Run recorded in the Data Directory, including those started by other accounts and by the scheduler. **Report** shows a Run's files with their outcome and reason; it stays on this machine. **Retry N failed** starts a new Run limited to the files that failed. **Request cancel** asks a Run of another process to stop. **Export Plan Summary** saves the latest Dry Run's plan as JSON.

## Restore

Restore works on this machine only. Download the objects of a Source and its Manifest from the server into a folder, then pick that folder and a target folder. A dry run checks every file against its SHA-256 and writes nothing; a restore writes the files, never overwriting a different existing file. The command line offers the same as \`sftpuploader restore --from <dir> --to <dir> [--dry-run]\`.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Everything delivered |
| 1 | Some files failed |
| 2 | Configuration error |
| 3 | Connection or sign-in failed (including a rejected or unknown host key) |
| 4 | Another Run holds the run lock |
| 130 | Cancelled |
`;

export const TOPICS: Topic[] = [
  { title: "Using SftpUploader", markdown: overview },
  { title: "First launch", markdown: firstLaunch },
  { title: "Scheduling uploads", markdown: scheduling },
  { title: "SFTP compatibility", markdown: sftpCompatibility },
];
