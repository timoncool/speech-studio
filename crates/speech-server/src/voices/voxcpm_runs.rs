mod schedule;
mod store;
#[cfg(test)]
pub(crate) mod tests;

use super::{voxcpm_adapter as adapter, voxcpm_data as data, voxcpm_process as process,
    voxcpm_profile as profile, voxcpm_train as train};
use crate::jobs::{self, JobQueue, JobStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, sync::Arc};
use store::History;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub request_id: String,
    pub dataset_id: String,
    pub revision: u64,
    pub profile_id: String,
    pub device_id: String,
    pub epochs: u32,
    pub rank: u32,
    pub alpha: f32,
    pub lr: f64,
    pub seed: u64,
    pub max_patches: u32,
    pub activation_checkpointing: bool,
    pub warm_start_adapter_id: Option<String>,
}

impl Request {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.request_id.trim().is_empty() || self.request_id.len() > 128
            || self.seed >= 1 << 53 || self.epochs == 0 || self.rank == 0 || self.max_patches == 0
            || self.alpha <= 0. || !self.alpha.is_finite() || self.lr <= 0. || !self.lr.is_finite()
            || self.profile_id.trim().is_empty() || self.device_id.trim().is_empty()
        {
            return Err("invalid_request".into());
        }
        Ok(())
    }

    fn recipe(&self) -> train::Recipe {
        train::Recipe {
            factors: train::Factors { rank: self.rank, alpha: self.alpha },
            epochs: self.epochs, lr: self.lr, seed: self.seed, max_patches: self.max_patches,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Queued, Running, Cancelling, Cancelled, Interrupted, Failed, Completed,
}

impl Status {
    fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Cancelling)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Run {
    pub run_id: String,
    pub job_id: String,
    pub attempt: u32,
    pub sequence: u64,
    pub status: Status,
    pub dataset_id: String,
    pub revision: u64,
    pub profile_id: String,
    pub device_id: String,
    pub recipe: Value,
    pub metrics: Value,
    pub adapter_ids: Vec<String>,
    pub can_warm_start: bool,
    pub can_resume: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    request: Request,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cancellations: Vec<String>,
    run: Run,
    context: adapter::RunContext,
    cli_sha256: String,
    tsv_sha256: String,
    rows: usize,
    warm_sha256: Option<String>,
    output: PathBuf,
}

// No public path, adapter digest or copy from the post-exit tree can
// construct real producer evidence. Tests substitute only the external runner.
#[cfg(test)]
type ProducerTag = Box<dyn FnOnce(Option<u32>) -> Result<[u8; 32]> + Send>;
#[derive(Clone)]
pub(crate) enum Challenge {
    Native([u8; 32]),
    #[cfg(test)]
    Simulated(Arc<dyn Fn(&adapter::RunContext, [u8; 16]) -> Result<ProducerTag> + Send + Sync>),
}

enum Evidence {
    Native(process::Producer),
    #[cfg(test)]
    Simulated(ProducerTag),
}
impl Challenge {
    fn begin(&self, run: &adapter::RunContext, nonce: [u8; 16]) -> Result<Evidence> {
        match self {
            Self::Native(key) => Ok(Evidence::Native(process::Producer::new(*key, run, nonce))),
            #[cfg(test)]
            Self::Simulated(mock) => mock(run, nonce).map(Evidence::Simulated),
        }
    }
}
impl Evidence {
    fn producer(&mut self) -> anyhow::Result<&mut process::Producer> {
        match self {
            Self::Native(producer) => Ok(producer),
            #[cfg(test)]
            Self::Simulated(_) => anyhow::bail!("test evidence cannot authorize real training"),
        }
    }

    fn finish(self, count: Option<u32>) -> anyhow::Result<[u8; 32]> {
        match self {
            Self::Native(producer) => producer.finish(count).map_err(|_| anyhow::anyhow!("producer_evidence_failed")),
            #[cfg(test)]
            Self::Simulated(mock) => mock(count).map_err(anyhow::Error::msg),
        }
    }
}

pub(crate) struct Runs {
    root: PathBuf,
    queue: JobQueue,
    pub(super) library: adapter::Library,
    pub(super) profile: adapter::Profile,
    pub(super) release: profile::Release,
    #[cfg(test)]
    pub(super) comparison: Option<super::voxcpm_ab::tests::Driver>,
    repo: PathBuf,
    models: PathBuf,
    challenge: Challenge,
    #[cfg(test)]
    simulation: Option<tests::Simulation>,
}

fn history_at(root: &Path) -> History {
    History(root.join("training/voxcpm2/runs"))
}

pub(crate) fn recover_at(root: &Path) -> Result<()> {
    history_at(root).recover()?;
    super::voxcpm_ab::recover(root)
}

pub(crate) fn list_at(root: &Path) -> Result<Vec<Run>> {
    Ok(history_at(root).records()?.into_iter().map(|r| r.run).collect())
}

pub(crate) fn read_at(root: &Path, id: &str) -> Result<Run> {
    history_at(root).read(id).map(|r| r.run)
}

pub(crate) fn replay_at(root: &Path, request: &Request) -> Result<Option<Run>> {
    history_at(root).replay(request)
}

pub(crate) fn bind_cancel(root: &Path, id: &str, attempt: u32, request_id: &str) -> Result<Run> {
    let history = history_at(root);
    history.read(id)?;
    // Serialize the request binding with History::admit/update, but never
    // hold its file lock across the queue's synchronous observer.
    let lock = std::fs::File::options().read(true).write(true)
        .open(history.0.join(".history")).map_err(|_| "storage_io")?;
    lock.lock().map_err(|_| "storage_io")?;
    let mut record = history.read(id)?;
    if record.run.attempt != attempt {
        return Err("attempt_conflict".into());
    }
    let key = blake3::hash(request_id.as_bytes()).to_hex().to_string();
    if record.cancellations.contains(&key) {
        return Ok(record.run);
    }
    if history.records()?.iter().any(|r| r.cancellations.contains(&key)) {
        return Err("request_conflict".into());
    }
    record.cancellations.push(key);
    let bytes = serde_json::to_vec(&record).map_err(|_| "invalid_run")?;
    crate::platform::fs::write_atomic(&history.0.join(format!("{id}.json")), &bytes).map_err(|_| "storage_io")?;
    Ok(record.run)
}

impl Runs {
    pub(crate) fn installed(&self) -> (&str, &profile::Release) {
        (&self.profile.profile_id, &self.release)
    }

    pub(crate) fn new(root: &Path, queue: JobQueue, library: adapter::Library, profile_id: String,
        release: profile::Release, repo: PathBuf, models: PathBuf, challenge: Challenge) -> Self {
        let profile = adapter::Profile {
            profile_id,
            train_gguf_sha256: speech_setup::voxcpm_runner::MODEL.sha256.into(),
            voxr_revision: release.revision.into(),
            voxr_version: release.version.into(),
            voxr_archive_sha256: release.archive.sha256.into(),
        };
        Self { root: root.into(), queue, library, profile, release, repo, models, challenge,
            #[cfg(test)]
            comparison: None,
            #[cfg(test)]
            simulation: None,
        }
    }

    fn history(&self) -> History {
        history_at(&self.root)
    }

    pub(crate) fn read(&self, id: &str) -> Result<Run> {
        self.history().read(id).map(|r| r.run)
    }

    pub(crate) fn list(&self) -> Result<Vec<Run>> {
        list_at(&self.root)
    }

    pub(crate) fn recover(&self) -> Result<()> {
        self.history().recover()
    }

    pub(crate) fn adapters(&self) -> Result<Vec<adapter::Adapter>> {
        #[cfg(test)]
        if self.comparison.is_some() {
            return self.library.list(&adapter::Current {
                profile: &self.profile, can_compare: self.release.can_compare, can_render: false,
                can_warm_start: self.release.can_warm_start,
            }).map_err(|_| "adapter_list_failed".into());
        }
        let snapshot = profile::snapshot(&self.repo, &self.models, Some(&self.release));
        self.library.list(&adapter::Current {
            profile: &self.profile, can_compare: snapshot.can_compare, can_render: snapshot.can_render,
            can_warm_start: snapshot.can_warm_start,
        }).map_err(|_| "adapter_list_failed".into())
    }

    pub(crate) async fn cancel(&self, id: &str, attempt: u32) -> Result<Run> {
        let run = self.read(id)?;
        if run.attempt != attempt {
            return Err("attempt_conflict".into());
        }
        if run.status.active() {
            match self.queue.cancel_training(&run.job_id, id).await {
                Ok(_) | Err(jobs::CancelError::Finished) => (),
                Err(jobs::CancelError::NotFound) => return Err("job_not_found".into()),
            }
        }
        self.read(id)
    }

    pub(crate) async fn create(self: &Arc<Self>, request: Request) -> Result<Run> {
        let service = self.clone();
        // Disconnecting the HTTP request cannot strand an admitted attempt.
        tokio::spawn(async move {
            let owner = service.clone();
            let admission = tokio::task::spawn_blocking(move || owner.prepare(request))
                .await.map_err(|_| "training_prepare_failed")??;
            let (run, Some((work, lease))) = admission else { return Ok(admission.0) };
            let history = service.history();
            let saved = run.clone();
            let meta = jobs::JobMeta::training(run.job_id.clone(), run.run_id.clone(), Box::new(move |status| {
                let _held = &lease;
                if let Err(reason) = history.observe(&saved, status) {
                    tracing::error!(%reason, "training state persistence failed");
                }
            }));
            let owner = service.clone();
            let job = Box::new(move |progress| owner.execute(work, progress));
            if service.queue.enqueue(meta, job).await.is_err() {
                service.history().observe(&run, Some(JobStatus::Error))?;
                return Err("enqueue_failed".into());
            }
            tokio::task::spawn_blocking(move || service.read(&run.run_id))
                .await.map_err(|_| "training_read_failed")?
        }).await.map_err(|_| "training_admission_failed")?
    }
}
