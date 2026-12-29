mod schedule;
mod store;
#[cfg(test)]
mod tests;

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
    run: Run,
    context: adapter::RunContext,
    cli_sha256: String,
    tsv_sha256: String,
    rows: usize,
    warm_sha256: Option<String>,
    output: PathBuf,
}

// The independent producer must receive the challenge before spawn. No
// pathname or post-exit digest is an input to the evidence provider.
pub(crate) type ProducerTag = Box<dyn FnOnce(Option<u32>) -> Result<[u8; 32]> + Send>;
pub(crate) type Challenge = Arc<dyn Fn(&adapter::RunContext, [u8; 16]) -> Result<ProducerTag> + Send + Sync>;

pub(crate) struct Runs {
    root: PathBuf,
    queue: JobQueue,
    library: adapter::Library,
    profile: adapter::Profile,
    release: profile::Release,
    repo: PathBuf,
    models: PathBuf,
    challenge: Challenge,
    #[cfg(test)]
    simulation: Option<tests::Simulation>,
}

impl Runs {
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
            simulation: None,
        }
    }

    fn history(&self) -> History {
        History(self.root.join("training/voxcpm2/runs"))
    }

    pub(crate) fn read(&self, id: &str) -> Result<Run> {
        self.history().read(id).map(|r| r.run)
    }

    pub(crate) fn list(&self) -> Result<Vec<Run>> {
        Ok(self.history().records()?.into_iter().map(|r| r.run).collect())
    }

    pub(crate) fn recover(&self) -> Result<()> {
        self.history().recover()
    }

    pub(crate) fn adapters(&self) -> Result<Vec<adapter::Adapter>> {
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
            service.read(&run.run_id)
        }).await.map_err(|_| "training_admission_failed")?
    }
}
