//! A caught panic is logged with a masked backtrace (docs/spec/delivery.md).
//! Its own test binary: the panic hook is process-wide.

use sftpuploader_core::config::LogLevel;
use sftpuploader_engine::logging::{
    LogSetup, Redactor, Surface, TARGET_PANIC, install_panic_hook, panic_masker,
};

#[test]
fn a_panic_is_logged_at_error_with_masked_identifiers_and_a_backtrace() {
    let env = |name: &str| match name {
        "HOME" => Some("/home/someone".to_owned()),
        "USER" => Some("someone".to_owned()),
        _ => None,
    };
    install_panic_hook(panic_masker(&env));
    let redactor = Redactor::new();
    redactor.set_values(["hunter2-pw"]);
    let logging = LogSetup::new(Surface::Tui)
        .pane(LogLevel::Error)
        .redactor(redactor)
        .build()
        .unwrap();
    let caught = {
        let _guard = logging.set_default();
        std::panic::catch_unwind(|| panic!("cannot read /home/someone/notes line 42 (hunter2-pw)"))
    };
    assert!(caught.is_err());
    let records = logging.handle().pane().unwrap().drain();
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.level, LogLevel::Error);
    assert_eq!(record.target, TARGET_PANIC);
    assert!(
        record
            .message
            .starts_with("internal error: cannot read {home}/notes line 42 (***) at "),
        "{}",
        record.message
    );
    assert!(record.message.contains("backtrace:"), "{}", record.message);
    assert!(!record.message.contains("someone"), "{}", record.message);
}
