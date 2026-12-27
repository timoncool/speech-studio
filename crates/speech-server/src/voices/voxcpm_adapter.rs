mod format;
mod storage;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

use super::voxcpm_train::{Factors, VerifiedAdapter};
pub(crate) use format::validate;
pub(crate) use storage::{ArtifactWriter, Attempt, Library, Production, Success};

pub(crate) const VOXR: &str = "6e48c3f1b66ce9106e6e885810d1b57304dd23e4";
pub(crate) const CAN_RESUME: bool = false;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub(crate) profile_id: String,
    pub(crate) train_gguf_sha256: String,
    pub(crate) voxr_revision: String,
    pub(crate) voxr_version: String,
    pub(crate) voxr_archive_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunContext {
    pub(crate) profile: Profile,
    pub(crate) run_id: String,
    pub(crate) attempt: u32,
    pub(crate) dataset_id: String,
    pub(crate) revision: u64,
    pub(crate) dataset_sha256: String,
    /// "cpu" or the producer's persistent physical card identity, never just "cuda".
    pub(crate) device_id: String,
    pub(crate) rank: u32,
    pub(crate) alpha: f32,
    pub(crate) lr: f64,
    pub(crate) epochs: u32,
    pub(crate) seed: u64,
    pub(crate) max_patches: u32,
    pub(crate) activation_checkpointing: bool,
    pub(crate) warm_start_adapter_id: Option<String>,
    pub(crate) eval_rows: usize,
}

impl std::ops::Deref for Provenance {
    type Target = RunContext;
    fn deref(&self) -> &Self::Target {
        &self.run
    }
}

/// Supplied by the verified run, never inferred from a safetensors header.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Provenance {
    #[serde(flatten)]
    pub(crate) run: RunContext,
    pub(crate) best_epoch: Option<u32>,
    /// Digests in epoch order, computed while streaming the original artifacts.
    pub(crate) epoch_sha256: Vec<String>,
    pub(crate) primary_sha256: String,
}

impl Provenance {
    fn factors(&self) -> Factors {
        Factors { rank: self.rank, alpha: self.alpha }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Epoch,
    Best,
    Last,
}

#[derive(Debug, Serialize)]
pub(crate) struct Adapter {
    pub(crate) adapter_id: String,
    pub(crate) run_id: String,
    pub(crate) epoch: u32,
    pub(crate) kind: Kind,
    pub(crate) profile_id: String,
    pub(crate) rank: u32,
    pub(crate) alpha: f32,
    pub(crate) can_compare: bool,
    pub(crate) can_render: bool,
    pub(crate) can_scale: bool,
    pub(crate) can_warm_start: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<&'static str>,
}

/// Capabilities of the independently verified native pair.
pub(crate) struct Current<'a> {
    pub(crate) profile: &'a Profile,
    pub(crate) can_compare: bool,
    pub(crate) can_render: bool,
    pub(crate) can_warm_start: bool,
}

/// Keep alive until the consumer exits, not just until its argv is built.
pub(crate) struct Snapshot {
    provenance: Provenance,
    epoch: u32,
    path: PathBuf,
    _guards: Vec<std::fs::File>,
}

impl Snapshot {
    pub(crate) fn provenance(&self) -> (&Provenance, u32) {
        (&self.provenance, self.epoch)
    }

    pub(crate) fn verified(&self, strength: f32) -> Result<VerifiedAdapter<'_>> {
        ensure!(strength == 1., "voxr does not support scaling");
        Ok(VerifiedAdapter { path: &self.path, factors: self.provenance.factors() })
    }

    pub(crate) fn warm_start(&self, factors: Factors) -> Result<VerifiedAdapter<'_>> {
        ensure!(self.provenance.factors() == factors, "warm start recipe mismatch");
        self.verified(1.)
    }
}
