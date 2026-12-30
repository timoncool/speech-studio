use super::*;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Participation {
    Joined,
    Paused,
    Cancelled,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Subscription {
    id: String,
    attempt: u64,
    window: String,
    participation: Participation,
}

fn fingerprint(window: Uuid) -> String {
    blake3::hash(window.as_bytes()).to_hex().to_string()
}

impl Subscription {
    fn matches(&self, id: &str, attempt: u64) -> bool {
        self.id == id && self.attempt == attempt
    }
}

impl PersistentState {
    pub(super) fn clear_subscriptions(&mut self, id: &str, attempt: u64) {
        self.subscriptions.retain(|s| !s.matches(id, attempt));
    }

    pub(super) fn paused_subscription(&self, job: &DownloadJob, window: Option<Uuid>) -> bool {
        let Some(window) = window.map(fingerprint) else { return false };
        self.subscriptions.iter().any(|s| s.matches(&job.id, job.attempt)
            && s.window == window && s.participation == Participation::Paused)
    }

    pub(super) fn join(&mut self, job: &DownloadJob, window: Option<Uuid>, resume: bool) -> Result<bool, DlError> {
        let Some(window) = window.map(fingerprint).filter(|_| {
            job.resume_target.as_deref().is_some_and(|token| token.starts_with("generation:"))
        }) else {
            return if resume { Err(queue::busy()) } else { Ok(false) };
        };
        if let Some(current) = self.subscriptions.iter_mut()
            .find(|s| s.matches(&job.id, job.attempt) && s.window == window)
        {
            if resume && current.participation != Participation::Paused {
                return Err(queue::busy());
            }
            if current.participation == Participation::Joined { return Ok(false); }
            current.participation = Participation::Joined;
        } else {
            if resume { return Err(queue::busy()); }
            self.subscriptions.push(Subscription {
                id: job.id.clone(), attempt: job.attempt, window, participation: Participation::Joined,
            });
        }
        Ok(true)
    }

    fn joined(&self, id: &str, attempt: u64) -> usize {
        self.subscriptions.iter().filter(|s| s.matches(id, attempt)
            && s.participation == Participation::Joined).count()
    }

    pub(super) fn detach(&mut self, job: &DownloadJob, window: Option<Uuid>, action: &str) -> Result<bool, DlError> {
        let joined = self.joined(&job.id, job.attempt);
        if joined == 0 { return Ok(false); }
        let window = window.map(fingerprint);
        let current = self.subscriptions.iter_mut()
            .find(|s| s.matches(&job.id, job.attempt) && Some(&s.window) == window.as_ref());
        // A repeated stop from a detached window must not stop the remaining owner.
        if let Some(subscription) = current {
            if subscription.participation != Participation::Joined { return Err(queue::busy()); }
            if joined > 1 {
                subscription.participation = if action == "pause" {
                    Participation::Paused
                } else {
                    Participation::Cancelled
                };
                return Ok(true);
            }
        } else if joined > 1 {
            return Err(queue::busy());
        }
        self.clear_subscriptions(&job.id, job.attempt);
        Ok(false)
    }
}

impl Downloads {
    pub(crate) fn decorate_subscriptions(&self, value: &mut Value, window: Option<Uuid>) {
        let state = lock(&self.inner.state);
        let window = window.map(fingerprint);
        let decorate = |job: &mut Value| {
            let Some(fields) = job.as_object_mut() else { return };
            fields.remove("subscribers");
            fields.remove("subscription");
            let Some(id) = fields.get("id").and_then(Value::as_str) else { return };
            let Some(attempt) = fields.get("attempt").and_then(Value::as_u64) else { return };
            let count = state.joined(id, attempt);
            if count == 0 { return; }
            let participation = state.subscriptions.iter()
                .find(|s| s.matches(id, attempt) && Some(&s.window) == window.as_ref())
                .map(|s| s.participation);
            let label = match participation {
                Some(Participation::Joined) => "joined",
                Some(Participation::Paused) => "paused",
                Some(Participation::Cancelled) => "cancelled",
                None => "other",
            };
            fields.insert("subscribers".into(), count.into());
            fields.insert("subscription".into(), label.into());
        };
        for key in ["active", "download"] {
            if let Some(job) = value.get_mut(key) { decorate(job); }
        }
        if let Some(items) = value.pointer_mut("/queue/items").and_then(Value::as_array_mut) {
            for job in items { decorate(job); }
        }
    }
}
