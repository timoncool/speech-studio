use serde::{Deserialize, Serialize};

use super::DownloadJob;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueSnapshot {
    pub revision: u64,
    pub items: Vec<DownloadJob>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DownloadSnapshot {
    pub active: Option<DownloadJob>,
    pub queue: QueueSnapshot,
}

impl QueueSnapshot {
    pub(super) fn record(&mut self, active: Option<&DownloadJob>) {
        self.revision = self.revision.checked_add(1).expect("download queue revision exhausted");
        if let Some(job) = active {
            if let Some(previous) = self.items.iter_mut().find(|item| item.id == job.id && item.attempt == job.attempt) {
                *previous = job.clone();
            } else {
                self.items.push(job.clone());
            }
        }
    }
}
