//! Help text of the terminal UI: the `?` tips (the text a GUI tooltip
//! shows, word for word where the GUI has that tooltip) and the Help
//! topics. The "Keys" topic is built from the pages' own key tables, so it
//! stays in step with the key hints.

use sftpuploader_core::config::PackagingPolicy;

use super::pages::{PageId, Tip};

/// A `?` tip: a title and its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TipText {
    pub title: &'static str,
    pub text: &'static str,
}

/// The packaging policy tooltip of the GUI Upload screen (upload as-is).
pub const POLICY_UPLOAD: TipText = TipText {
    title: "Packaging policy: upload as-is",
    text: "Upload as-is (default): each file is uploaded individually under its own name. Only files matched by an Archive rule are packed into zip Archives; Ignore rules skip files.",
};

/// The packaging policy tooltip of the GUI Upload screen (archive).
pub const POLICY_ARCHIVE: TipText = TipText {
    title: "Packaging policy: archive",
    text: "Archive: every file that no rule keeps or ignores is packed into zip Archives, one per group (and run). Keep rules let chosen files still go up as-is; Ignore rules skip files.",
};

/// Tips whose text the GUI shows as a tooltip, word for word.
pub const GUI_TOOLTIPS: &[TipText] = &[POLICY_UPLOAD, POLICY_ARCHIVE];

pub const TIP_UPLOAD: TipText = TipText {
    title: "Upload",
    text: "Pick the Sources with Space, then R uploads them, D makes a Dry Run (scan and plan only, nothing is uploaded) and S scans. The table has one row per Source; Enter or the arrows expand it to its files and Archives. T retries the files that failed in the last Run. P shows the Plan Summary of the last Dry Run and E exports it. Press ? on a Source row for its packaging policy.",
};

pub const TIP_PLAN: TipText = TipText {
    title: "Plan Summary",
    text: "The masked, aggregate result of the last Dry Run: counts and sizes per rule, per Archive set and per default-routed bucket, plus warnings. It holds no real paths, so it is the Dry Run output that may be shared. E exports it as JSON.",
};

pub const TIP_HISTORY: TipText = TipText {
    title: "History",
    text: "Every Run recorded in the shared Upload State: Runs of other accounts and of the scheduler too. 2 shows only Live (running) Runs, 3 only yours, F only Runs with failures. R starts a new Run limited to the files that failed in the selected Run. X asks the selected Run to cancel, even when another process runs it. J and C export its Report as JSON or CSV into the report folder; the Report stays local.",
};

pub const TIP_HELP: TipText = TipText {
    title: "Help",
    text: "Up and Down choose a topic, PgUp and PgDn scroll it. The Keys topic lists every key binding.",
};

pub const TIP_SETTINGS: TipText = TipText {
    title: "Settings",
    text: "The configuration: Destination, Secrets, Sources, rules, packaging profiles, Upload, Manifest, Data Directory, Reports and logs.",
};

pub const TIP_SETTINGS_DESTINATION: TipText = TipText {
    title: "Destination",
    text: "The SFTP server every Run uploads to. Leave the host key fingerprint empty to be asked on the first connection; the key you trust is saved for your account. F5 checks the connection with the settings as edited.",
};

pub const TIP_SETTINGS_SECRETS: TipText = TipText {
    title: "Secrets",
    text: "Passwords and keys, by name and state only: values are never shown. Enter stores a value in this account's Secret Store, Delete clears it. A Secret from the environment wins over the store.",
};

pub const TIP_SETTINGS_SOURCES: TipText = TipText {
    title: "Sources",
    text: "The folders and buckets a Run uploads. Everyone may add Sources of their own; machine Sources can be removed only when the Machine Config is writable. Edits to a read-only Machine Config become your overrides: Delete reverts one. Patterns are checked as you type and show how many files they match, never their names.",
};

pub const TIP_SETTINGS_PROFILES: TipText = TipText {
    title: "Packaging profiles",
    text: "Shared packaging rules and patterns that Sources name. A read-only machine profile is edited by duplicating it (D) into your own folder. A profile in use cannot be deleted. Saving bumps its version.",
};

pub const TIP_RULE_KINDS: TipText = TipText {
    title: "Rule kinds",
    text: "Ignore: matching files are skipped. Keep: matching files go up as-is even under the archive policy. Archive: matching files are packed into a zip named after the rule. Machine rules come first, then yours; patterns match the Source-relative path, case-insensitive.",
};

/// The tip as the shell shows it.
pub fn tip(text: TipText) -> Tip {
    Tip {
        title: text.title.to_owned(),
        text: text.text.to_owned(),
    }
}

/// The policy tip of a Source.
pub fn policy_tip(source: &str, policy: PackagingPolicy) -> Tip {
    let text = match policy {
        PackagingPolicy::Archive => POLICY_ARCHIVE,
        PackagingPolicy::Upload => POLICY_UPLOAD,
    };
    Tip {
        title: format!("{source}: {}", text.title),
        text: text.text.to_owned(),
    }
}

/// One Help topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    pub title: &'static str,
    pub text: String,
}

/// Keys every page shares (the shell's).
pub const SHELL_KEYS: &[(&str, &str)] = &[
    ("F9-F12", "Upload, History, Settings, Help"),
    ("^Q", "quit (asks first during a Run)"),
    ("?", "help for what is shown or selected"),
];

/// The Help topics. `keys` are the key tables of the pages, in tab order.
pub fn topics(keys: &[(PageId, &[(&str, &str)])]) -> Vec<Topic> {
    vec![
        Topic {
            title: "Keys",
            text: keys_text(keys),
        },
        Topic {
            title: "Upload and packaging",
            text: format!(
                "{}\n\n{}\n\n{}\n\n\
                 Rules: an Ignore rule skips the files it matches, a Keep rule \
                 uploads them as-is even under the archive policy, an Archive \
                 rule packs them into zip Archives (one per group and run).",
                TIP_UPLOAD.text, POLICY_UPLOAD.text, POLICY_ARCHIVE.text
            ),
        },
        Topic {
            title: "Plan Summary",
            text: TIP_PLAN.text.to_owned(),
        },
        Topic {
            title: "History",
            text: TIP_HISTORY.text.to_owned(),
        },
        Topic {
            title: "Scheduling",
            text: include_str!("../../../../docs/scheduling.md").to_owned(),
        },
        Topic {
            title: "First launch",
            text: include_str!("../../../../docs/first-launch.md").to_owned(),
        },
        Topic {
            title: "About",
            text: format!(
                "SftpUploader {}\n\n\
                 The Restore screen is not part of the terminal UI: use \
                 `sftpuploader restore`. `sftpuploader --help` lists every \
                 command-line option.",
                sftpuploader_core::TOOL_VERSION
            ),
        },
    ]
}

fn keys_text(keys: &[(PageId, &[(&str, &str)])]) -> String {
    let mut sections = vec![("Everywhere", SHELL_KEYS)];
    sections.extend(keys.iter().map(|(page, keys)| (page.title(), *keys)));
    let mut text = String::new();
    for (title, keys) in sections {
        if keys.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(title);
        text.push('\n');
        for (key, what) in keys {
            text.push_str(&format!("  {key:<10} {what}\n"));
        }
    }
    text
}
