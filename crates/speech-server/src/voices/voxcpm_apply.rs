use super::{voxcpm_ab as ab, voxcpm_adapter as adapter, voxcpm_runs::Runs};
use crate::{engines::tts_host, AppState};
use serde::{Deserialize, Serialize};
use std::{path::{Path, PathBuf}, sync::{Arc, Mutex, Weak}};

#[cfg(test)]
pub(crate) mod tests;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Choice {
    Inherit {},
    Off {},
    Use {
        adapter_id: String,
        #[serde(default, deserialize_with = "unit_scale", skip_serializing_if = "Option::is_none")]
        scale: Option<f64>,
    },
}

fn unit_scale<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<f64>, D::Error> {
    match f64::deserialize(input)? {
        1.0 => Ok(Some(1.0)),
        _ => Err(serde::de::Error::custom("unsupported_adapter_scale")),
    }
}

impl Default for Choice {
    fn default() -> Self { Self::Inherit {} }
}

impl Choice {
    pub(crate) fn inherits(&self) -> bool { matches!(self, Self::Inherit {}) }

    pub(crate) fn id(&self) -> Option<&str> {
        match self {
            Self::Use { adapter_id, .. } => Some(adapter_id),
            _ => None,
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if let Self::Use { adapter_id, scale } = self {
            if !(1..=128).contains(&adapter_id.len())
                || !adapter_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err("invalid_adapter_id".into());
            }
            if scale.is_some_and(|s| s != 1.) {
                return Err("unsupported_adapter_scale".into());
            }
        }
        Ok(())
    }
}

pub(crate) const BLOCKED: &str = "blocked_upstream_release";

// SpeechPaths is also constructed outside HTTP; never infer a producer key from files.
type Service = (PathBuf, PathBuf, Weak<Runs>);
static SERVICES: Mutex<Vec<Service>> = Mutex::new(Vec::new());

pub(crate) fn register(state: &AppState) {
    let Some(runs) = &state.voxcpm else { return };
    let mut services = SERVICES.lock().expect("voxcpm services");
    services.retain(|(_, _, weak)| weak.strong_count() != 0);
    services.push((state.repo_root.clone(), state.models_root.clone(), Arc::downgrade(runs)));
}

fn service(repo: &Path, models: &Path) -> Result<Arc<Runs>, String> {
    let services = SERVICES.lock().map_err(|_| "profile_unavailable")?;
    let mut matches = services.iter().filter(|(r, m, _)| r == repo && m == models)
        .filter_map(|(_, _, weak)| weak.upgrade());
    let runs = matches.next().ok_or(BLOCKED)?;
    if matches.any(|other| !Arc::ptr_eq(&runs, &other)) || !runs.release.can_compare {
        return Err("profile_unavailable".into());
    }
    Ok(runs)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    repo: PathBuf,
    models: PathBuf,
    id: String,
    pub(crate) key: String,
}

pub(crate) struct Weights {
    snapshot: adapter::Snapshot,
}

impl std::fmt::Debug for Weights {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VoxCPM2 weights")
    }
}

impl Route {
    pub(crate) fn pin(&self) -> Result<Weights, String> {
        let runs = service(&self.repo, &self.models)?;
        let snapshot = runs.library.open(&self.id, &runs.profile).map_err(|_| "adapter_unavailable")?;
        if self.key != Self::key(&runs, &snapshot, &self.id)? {
            return Err("snapshot_changed".into());
        }
        Ok(Weights { snapshot })
    }

    fn key(runs: &Runs, snapshot: &adapter::Snapshot, id: &str) -> Result<String, String> {
        let fingerprint = ab::fingerprint(runs, snapshot, None)?;
        Ok(blake3::hash(format!("voxr:voxcpm_clone:lora_a/b:q_proj,v_proj:v1:{id}:{fingerprint}").as_bytes()).to_string())
    }

    pub(crate) fn capture(repo: &Path, models: &Path, id: &str) -> Result<Self, String> {
        let runs = service(repo, models)?;
        let snapshot = runs.library.open(id, &runs.profile).map_err(|_| "adapter_unavailable")?;
        snapshot.verified(1.).map_err(|_| "invalid_adapter")?;
        let (record, _) = snapshot.provenance();
        let data = super::voxcpm_data::Store::new(repo).read(&record.dataset_id, None).map_err(|e| e.code)?;
        if !data.consent { return Err("consent_required".into()); }
        if data.summary.revision != record.revision { return Err("revision_conflict".into()); }
        ab::check_render(repo, models, &runs, &record.device_id)?;
        let key = Self::key(&runs, &snapshot, id)?;
        Ok(Self { repo: repo.into(), models: models.into(), id: id.into(), key })
    }

    pub(crate) fn verify(&self) -> Result<(), String> {
        if &Self::capture(&self.repo, &self.models, &self.id)? != self {
            return Err("snapshot_changed".into());
        }
        Ok(())
    }

    pub(crate) fn synth(&self, req: &tts_host::Request<'_>) -> Result<tts_host::Synth, String> {
        let _pass = super::voxcpm_profile::render_pass();
        crate::jobs::check_cancelled()?;
        let runs = service(&self.repo, &self.models)?;
        let adapter = self.pin()?;
        self.verify()?;
        let seed = (if req.params.seed_mode == "random" { req.fresh_seed } else { req.params.seed })
            % tts_host::SEED_RANGE;
        let started = std::time::Instant::now();
        let reference = req.ref_wav.ok_or("reference_required")?;
        let guard = super::RenderInput::open(reference).map_err(|_| "reference_changed")?;
        let samples = ab::render(&self.repo, &self.models, &runs, &adapter.snapshot, req.text, seed, reference)?;
        guard.verify(reference).map_err(|_| "reference_changed")?;
        self.verify()?;
        crate::jobs::check_cancelled()?;
        if let Some(live) = &req.live { live.chunk(&samples, 48_000); }
        Ok(tts_host::Synth {
            samples, sr: 48_000, seed, temperature: 0., seconds: started.elapsed().as_secs_f64(),
            defects: Vec::new(), flawed: None, reference_digest: None,
        })
    }
}
