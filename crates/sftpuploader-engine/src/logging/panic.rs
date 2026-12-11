//! Caught panics: logged with a masked backtrace (docs/spec/delivery.md).

use std::panic::PanicHookInfo;

use sftpuploader_core::mask::Masker;

/// Masks the account's identifiers in panic messages and backtraces: the
/// home folder as `{home}`, the user name as `{user}`, the machine name as
/// `{machine}`. Line numbers stay.
pub fn panic_masker(env: &dyn Fn(&str) -> Option<String>) -> Masker {
    let home = env("HOME")
        .or_else(|| env("USERPROFILE"))
        .unwrap_or_default();
    let user = env("USER").or_else(|| env("USERNAME")).unwrap_or_default();
    let machine = gethostname::gethostname().to_string_lossy().into_owned();
    Masker::new()
        .keep_digits()
        .literal(&home, "{home}")
        .literal(&user, "{user}")
        .literal(&machine, "{machine}")
}

/// Logs a panic under [`super::TARGET_PANIC`] at error: message, location
/// and backtrace, masked by `masker` (and redacted by the sinks).
pub fn log_panic(info: &PanicHookInfo<'_>, masker: &Masker) {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".to_owned());
    let location = info
        .location()
        .map(|l| format!("{}:{}", l.file(), l.line()))
        .unwrap_or_default();
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    if !tracing::dispatcher::has_been_set() {
        // Before logging is set up: stderr is all there is.
        eprintln!(
            "internal error: {} at {}",
            masker.mask(&message),
            masker.mask(&location)
        );
        return;
    }
    tracing::error!(
        target: "sftpuploader::panic",
        "internal error: {} at {}\nbacktrace:\n{}",
        masker.mask(&message),
        masker.mask(&location),
        masker.mask(&backtrace)
    );
}

/// Replaces the default panic hook (which prints to stderr: wrong for the
/// terminal UI) by [`log_panic`]. The surface catches the unwind and exits
/// 70 or shows its internal-error dialog.
pub fn install_panic_hook(masker: Masker) {
    std::panic::set_hook(Box::new(move |info| log_panic(info, &masker)));
}
