//! Verification: checks that an object on the server matches what was
//! uploaded, at one of the levels Size, Hash or ReadBack (GLOSSARY.md).
//!
//! - Size: STAT, compare the size.
//! - Hash: run `upload.verify_command` (`{path}` replaced by the shell-quoted
//!   path) on the server; the first word of its output is the SHA-256.
//! - ReadBack: read the object back and hash it locally.
//!
//! [`AccessPolicy`] decides what happens when the server cannot be read
//! (Write-only Access, `sftp.remote_access`).

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use sftpuploader_core::config::{RemoteAccess, Verification};
use sftpuploader_core::hash::Sha256Hasher;
use tokio::io::AsyncWrite;

use crate::remote::{RemoteError, RemoteErrorKind, RemoteSession};

/// What the server says about one object.
pub(crate) enum Verdict {
    Verified,
    /// The object differs; the message says how.
    Mismatch(String),
    /// The check could not be done (refused, unsupported, failed).
    CannotVerify(RemoteError),
}

/// How to verify, from `[upload]`.
pub(crate) struct Verifier<'a> {
    pub level: Verification,
    pub command: &'a str,
    pub timeout: Duration,
}

impl Verifier<'_> {
    /// Checks the object at `path` against the `size` bytes with lower-case
    /// hex `sha256` that were sent.
    pub(crate) async fn verify(
        &self,
        session: &mut dyn RemoteSession,
        path: &str,
        size: u64,
        sha256: &str,
    ) -> Verdict {
        match self.level {
            Verification::Off => Verdict::Verified,
            Verification::Size => match session.stat(path).await {
                Ok(Some(info)) if info.size == size => Verdict::Verified,
                Ok(Some(info)) => {
                    Verdict::Mismatch(format!("{} bytes on the server, {size} sent", info.size))
                }
                Ok(None) => Verdict::Mismatch("the object is missing on the server".into()),
                Err(e) => Verdict::CannotVerify(e),
            },
            Verification::Hash => {
                let command = self.command.replace("{path}", &shell_quote(path));
                let output =
                    match tokio::time::timeout(self.timeout, session.run_command(&command)).await {
                        Ok(Ok(output)) => output,
                        Ok(Err(e)) => return Verdict::CannotVerify(e),
                        Err(_) => {
                            return Verdict::CannotVerify(RemoteError::failed(format!(
                                "the verify command took longer than {} s",
                                self.timeout.as_secs()
                            )));
                        }
                    };
                let stdout = String::from_utf8_lossy(&output.stdout);
                let digest = stdout.split_whitespace().next().unwrap_or_default();
                if output.exit_status != Some(0) || !is_sha256(digest) {
                    // Unsupported: this server cannot hash the object for
                    // us (no such command, no shell, no read permission).
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    return Verdict::CannotVerify(RemoteError::new(
                        RemoteErrorKind::Unsupported,
                        format!(
                            "the verify command gave no SHA-256 (exit status {}): {}",
                            output
                                .exit_status
                                .map_or_else(|| "none".to_owned(), |s| s.to_string()),
                            stderr.trim()
                        ),
                    ));
                }
                compare_sha256(&digest.to_ascii_lowercase(), sha256)
            }
            Verification::ReadBack => {
                let mut sink = HashingSink::default();
                if let Err(e) = session.read(path, &mut sink).await {
                    return Verdict::CannotVerify(e);
                }
                let read = sink.0.bytes();
                if read != size {
                    return Verdict::Mismatch(format!("{read} bytes read back, {size} sent"));
                }
                compare_sha256(&sink.0.finish_hex(), sha256)
            }
        }
    }
}

fn compare_sha256(on_server: &str, sent: &str) -> Verdict {
    if on_server.eq_ignore_ascii_case(sent) {
        Verdict::Verified
    } else {
        Verdict::Mismatch(format!(
            "SHA-256 on the server is {on_server}, {sent} was sent"
        ))
    }
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// One POSIX shell word: single-quoted, inner quotes as `'\''`.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Hashes whatever is written to it.
#[derive(Default)]
struct HashingSink(Sha256Hasher);

impl AsyncWrite for HashingSink {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.0.update(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Write-only Access for one Run: whether the server is read at all.
pub(crate) struct AccessPolicy {
    access: RemoteAccess,
    /// Reads are off: configured `write_only`, or `auto` after a refusal.
    write_only: bool,
    warned: bool,
}

/// What to do with a file whose check could not be done.
pub(crate) enum Unverifiable {
    /// Accept the file unverified; the message is a Run warning to emit
    /// (once per Run).
    Accept(Option<String>),
    /// Fail the file with this reason.
    Fail(String),
}

impl AccessPolicy {
    pub(crate) fn new(access: RemoteAccess) -> Self {
        Self {
            access,
            write_only: access == RemoteAccess::WriteOnly,
            warned: false,
        }
    }

    /// Whether to verify at all. When not, the first call per Run returns a
    /// warning to emit.
    pub(crate) fn should_verify(&mut self, level: Verification) -> (bool, Option<String>) {
        if level == Verification::Off {
            return (false, None);
        }
        if !self.write_only {
            return (true, None);
        }
        (
            false,
            self.warn_once(|| {
                "verification is skipped: the Destination has write-only access, so the \
             Run trusts the Upload State instead of reading the server"
                    .to_owned()
            }),
        )
    }

    /// Decides about a check the server could not do. With `auto` access a
    /// refusal turns the Destination write-only for the rest of the Run.
    pub(crate) fn unverifiable(&mut self, error: &RemoteError) -> Unverifiable {
        let refused = matches!(
            error.kind,
            RemoteErrorKind::Denied | RemoteErrorKind::Unsupported
        );
        if self.access == RemoteAccess::Auto && refused {
            self.write_only = true;
            let message = error.message.clone();
            return Unverifiable::Accept(self.warn_once(|| {
                format!(
                    "the server refuses to be read ({message}); treating the Destination as \
                     write-only: verification is skipped for the rest of the Run"
                )
            }));
        }
        Unverifiable::Fail(format!("cannot verify: {error}"))
    }

    fn warn_once(&mut self, message: impl FnOnce() -> String) -> Option<String> {
        if self.warned {
            return None;
        }
        self.warned = true;
        Some(message())
    }
}
