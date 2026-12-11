//! The first-connection host-key prompt (docs/spec/sftp-and-security.md,
//! "Host keys").
//!
//! With no `sftp.host_key_fingerprint` configured, the adapter refuses the
//! server's key ([`RemoteErrorKind::UnknownHostKey`]). An engine built with
//! [`Engine::with_host_key_decider`] then emits
//! [`RunEvent::HostKeyPrompt`], asks the decider and emits
//! [`RunEvent::HostKeyDecided`]. Accepted: the Run connects again with the
//! SHA-256 fingerprint pinned (for this Run only: saving it in the
//! configuration is the surface's job). Rejected, or no decider: exit 3.
//! A Dry Run never connects, so it never asks.
//!
//! [`HostKeyPrompts`] is a ready decider for interactive surfaces: the Run
//! parks its question there, the surface shows it (on the event, or by
//! polling [`HostKeyPrompts::pending`]) and answers with
//! [`HostKeyPrompts::answer`].
//!
//! [`RemoteErrorKind::UnknownHostKey`]: crate::remote::RemoteErrorKind::UnknownHostKey
//! [`Engine::with_host_key_decider`]: crate::Engine::with_host_key_decider
//! [`RunEvent::HostKeyPrompt`]: crate::RunEvent::HostKeyPrompt
//! [`RunEvent::HostKeyDecided`]: crate::RunEvent::HostKeyDecided

use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::RunId;

/// What the user is asked: the server and its key in both fingerprint forms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct HostKeyQuestion {
    pub run_id: RunId,
    pub host: String,
    pub port: u16,
    /// `SHA256:<base64>`: the form that is pinned when accepted.
    pub sha256: String,
    /// `MD5:aa:bb:...`, for comparing with older tools.
    pub md5: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum HostKeyDecision {
    /// Trust the key for this Run (the surface saves it).
    Accept,
    /// Do not connect: the Run ends with exit code 3.
    Reject,
}

/// Decides whether to trust a host key no pin covers. The Run waits for the
/// answer (a cancelled Run drops the future).
#[async_trait]
pub trait HostKeyDecider: Send + Sync {
    async fn decide(&self, question: &HostKeyQuestion) -> HostKeyDecision;
}

/// A decider that parks each question until the surface answers it. One
/// question at a time (one Run at a time per surface); a newer question
/// replaces an older one, which is then rejected. Cheap to clone.
#[derive(Clone, Default)]
pub struct HostKeyPrompts {
    pending: Arc<Mutex<Option<Pending>>>,
}

struct Pending {
    question: HostKeyQuestion,
    answer: oneshot::Sender<HostKeyDecision>,
}

impl HostKeyPrompts {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The question a Run is waiting on, if any.
    pub fn pending(&self) -> Option<HostKeyQuestion> {
        self.lock().as_ref().map(|p| p.question.clone())
    }

    /// Answers the question of Run `run_id`. False when that Run is not
    /// waiting (already answered, cancelled, or another Run).
    pub fn answer(&self, run_id: RunId, decision: HostKeyDecision) -> bool {
        let mut pending = self.lock();
        if pending.as_ref().is_none_or(|p| p.question.run_id != run_id) {
            return false;
        }
        let Some(p) = pending.take() else {
            return false;
        };
        p.answer.send(decision).is_ok()
    }
}

/// Withdraws the question when the waiting Run stops waiting (answered or
/// cancelled).
struct Withdraw<'a> {
    prompts: &'a HostKeyPrompts,
    run_id: RunId,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        let mut pending = self.prompts.lock();
        if pending
            .as_ref()
            .is_some_and(|p| p.question.run_id == self.run_id)
        {
            pending.take();
        }
    }
}

#[async_trait]
impl HostKeyDecider for HostKeyPrompts {
    async fn decide(&self, question: &HostKeyQuestion) -> HostKeyDecision {
        let (tx, rx) = oneshot::channel();
        *self.lock() = Some(Pending {
            question: question.clone(),
            answer: tx,
        });
        let _withdraw = Withdraw {
            prompts: self,
            run_id: question.run_id,
        };
        rx.await.unwrap_or(HostKeyDecision::Reject)
    }
}
