//! `--set-secret`, `--clear-secret` and `--list-secrets`
//! (docs/spec/state-secrets-config.md). Values are read from a prompt or
//! stdin, never argv, and are never printed.

use std::io::{IsTerminal, Read, Write};

use sftpuploader_core::config::{Config, SourceType};
use sftpuploader_engine::secrets::{
    LayeredSecrets, Secret, SecretState, SecretStore, SecretStoreError, names,
};
use zeroize::Zeroizing;

const EXIT_OK: u8 = 0;
const EXIT_CONFIG: u8 = 2;

/// Reads a Secret value: a no-echo prompt on a terminal, otherwise all of
/// stdin with one final newline removed.
pub fn read_value(name: &str) -> std::io::Result<Zeroizing<String>> {
    let stdin = std::io::stdin();
    let mut value = if stdin.is_terminal() {
        Zeroizing::new(rpassword::prompt_password(format!("Value for {name}: "))?)
    } else {
        let mut value = Zeroizing::new(String::new());
        stdin.lock().read_to_string(&mut value)?;
        value
    };
    let newline = if value.ends_with("\r\n") {
        2
    } else {
        usize::from(value.ends_with('\n'))
    };
    let len = value.len() - newline;
    value.truncate(len);
    Ok(value)
}

/// The full Secret name for `input`, or a message on stderr.
fn canonical(input: &str, stderr: &mut dyn Write) -> Option<String> {
    let name = names::canonical(input);
    if name.is_none() {
        let _ = writeln!(
            stderr,
            "error: {input:?} is not a Secret name; use sftp_password, sftp_key_passphrase, \
             s3_<source>_access_key or s3_<source>_secret_key"
        );
    }
    name
}

fn store_or_report<'a>(
    secrets: &'a LayeredSecrets,
    problem: Option<&SecretStoreError>,
    stderr: &mut dyn Write,
) -> Option<&'a SecretStore> {
    let store = secrets.store();
    if store.is_none() {
        let reason = problem.map_or_else(|| "it is not available".to_string(), ToString::to_string);
        let _ = writeln!(stderr, "error: cannot use the Secret Store: {reason}");
    }
    store
}

/// `--set-secret <name>`: `read` supplies the value (see [`read_value`]).
pub fn set_secret(
    secrets: &LayeredSecrets,
    problem: Option<&SecretStoreError>,
    input: &str,
    read: &mut dyn FnMut(&str) -> std::io::Result<Zeroizing<String>>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let Some(name) = canonical(input, stderr) else {
        return EXIT_CONFIG;
    };
    let Some(store) = store_or_report(secrets, problem, stderr) else {
        return EXIT_CONFIG;
    };
    let value = match read(&name) {
        Ok(value) => value,
        Err(e) => {
            let _ = writeln!(stderr, "error: cannot read the value of {name}: {e}");
            return EXIT_CONFIG;
        }
    };
    if value.is_empty() {
        let _ = writeln!(
            stderr,
            "error: empty value for {name}; use --clear-secret to remove it"
        );
        return EXIT_CONFIG;
    }
    if let Err(e) = store.set(&name, &Secret::new(value.as_str())) {
        let _ = writeln!(stderr, "error: {e}");
        return EXIT_CONFIG;
    }
    let _ = writeln!(stdout, "{name} saved in the Secret Store");
    if secrets.status(&name).via_env {
        let _ = writeln!(
            stderr,
            "note: {name} is also supplied by the environment, which wins over the store"
        );
    }
    EXIT_OK
}

/// `--clear-secret <name>`.
pub fn clear_secret(
    secrets: &LayeredSecrets,
    problem: Option<&SecretStoreError>,
    input: &str,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let Some(name) = canonical(input, stderr) else {
        return EXIT_CONFIG;
    };
    let Some(store) = store_or_report(secrets, problem, stderr) else {
        return EXIT_CONFIG;
    };
    match store.clear(&name) {
        Ok(true) => {
            let _ = writeln!(stdout, "{name} cleared");
            EXIT_OK
        }
        Ok(false) => {
            let _ = writeln!(stdout, "{name} was not set in the Secret Store");
            EXIT_OK
        }
        Err(e) => {
            let _ = writeln!(stderr, "error: {e}");
            EXIT_CONFIG
        }
    }
}

/// `--list-secrets`: one tab-separated row per Secret, `name state source`,
/// where state is set, unset or unreadable and source is environment, store
/// or `-`. Lists the SFTP Secrets, the keys of each S3 Source in `config`
/// and anything else stored. Never values.
pub fn list_secrets(
    secrets: &LayeredSecrets,
    problem: Option<&SecretStoreError>,
    config: Option<&Config>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    if let Some(problem) = problem {
        let _ = writeln!(
            stderr,
            "warning: cannot use the Secret Store ({problem}); listing the environment only"
        );
    }
    let (listed, warning) = secret_names(secrets, config);
    if let Some(warning) = warning {
        let _ = writeln!(stderr, "warning: {warning}");
    }

    let _ = writeln!(stdout, "name\tstate\tsource");
    for name in listed {
        let status = secrets.status(&name);
        let state = match status.state {
            SecretState::Set => "set",
            SecretState::Unset => "unset",
            SecretState::Unreadable => "unreadable",
        };
        let source = match (status.via_env, status.state) {
            (true, _) => "environment",
            (false, SecretState::Unset) => "-",
            (false, _) => "store",
        };
        let _ = writeln!(stdout, "{name}\t{state}\t{source}");
    }
    EXIT_OK
}

/// The Secret names to list: both SFTP names, the two keys of each S3
/// Source in `config`, then any other stored name. The warning says why
/// the store could not be listed.
pub fn secret_names(
    secrets: &LayeredSecrets,
    config: Option<&Config>,
) -> (Vec<String>, Option<String>) {
    let mut listed = vec![
        names::SFTP_PASSWORD.to_string(),
        names::SFTP_KEY_PASSPHRASE.to_string(),
    ];
    for source in config.iter().flat_map(|c| c.source.iter()) {
        if source.source_type == SourceType::S3 {
            listed.push(names::s3_access_key(&source.name));
            listed.push(names::s3_secret_key(&source.name));
        }
    }
    let mut warning = None;
    match secrets.store().map(SecretStore::names) {
        Some(Ok(stored)) => listed.extend(stored),
        Some(Err(e)) => warning = Some(e.to_string()),
        None => {}
    }
    let mut seen = std::collections::HashSet::new();
    listed.retain(|name| seen.insert(name.clone()));
    (listed, warning)
}
