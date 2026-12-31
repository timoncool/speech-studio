use anyhow::{ensure, Context, Result};
use speech_setup::package_catalogue as pkg;

pub(crate) const UNIT: &str = "amphionlive_9b_fp8";
pub(crate) const DESCRIPTOR: &str = "models/amphionlive/amphionlive.bundle.json";

// Only a locally reviewed complete ASSETS v1 inventory (including the descriptor,
// NVIDIA terms and voice reuse rights) can authorize a signed package.
pub(super) struct Approval {
    release: &'static str,
    files: &'static [pkg::FileEntry],
    revisions: [&'static str; 3],
    roots: [&'static str; 3],
}

#[cfg(test)]
thread_local! {
    static FIXTURES: std::cell::Cell<&'static [Approval]> = const { std::cell::Cell::new(&[]) };
}

pub(super) fn approvals() -> &'static [Approval] {
    #[cfg(test)]
    return FIXTURES.with(|fixtures| fixtures.get());
    #[cfg(not(test))]
    &[]
}

impl Approval {
    pub(super) fn adapter(&self) -> pkg::Adapter {
        pkg::Adapter {
            kind: pkg::Kind::Model,
            family: "audio".into(),
            protocol: UNIT.into(),
            abi: "v1".into(),
            variant: "fp8".into(),
            training: None,
            files: self.files.iter().map(|file| pkg::FileRule {
                role: file.role.clone(),
                root: pkg::Root::Models,
                path: file.path.clone(),
                extract: pkg::Extract::None,
                members: Default::default(),
            }).collect(),
        }
    }
}

pub(super) fn check(plan: &pkg::Plan<'_>) -> Result<()> {
    let Some(unit) = plan.units.iter().find(|unit| unit.unit_id == UNIT) else { return Ok(()) };
    let approved = approvals().iter().find(|item| item.release == unit.release_id)
        .context("artifact_pins_unverified")?;
    ensure!(plan.units.len() == 1 && unit.build.needs.is_empty()
        && matches!(unit.build.backend.as_str(), "cuda12" | "cuda13")
        && unit.family == "audio" && unit.kind == pkg::Kind::Model
        && unit.protocol == UNIT && unit.abi == "v1" && unit.build.variant == "fp8",
        "amphion_contract_mismatch");
    ensure!(plan.files.len() == approved.files.len()
        && plan.files.iter().all(|file| approved.files.contains(*file)), "amphion_pin_mismatch");
    ensure!(plan.files.iter().any(|file| file.root.destination(&file.path) == DESCRIPTOR)
        && plan.files.iter().all(|file| file.path.starts_with("amphionlive/")
            && !file.path.to_ascii_lowercase().ends_with(".py")
            && !file.path.to_ascii_lowercase().ends_with(".pt")), "amphion_layout");
    Ok(())
}

pub(crate) fn verify_descriptor(release: &str, path: &std::path::Path) -> Result<()> {
    let approved = approvals().iter().find(|item| item.release == release)
        .context("artifact_pins_unverified")?;
    let descriptor: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    ensure!(descriptor["schema_version"] == 1 && descriptor["family"] == UNIT, "amphion_contract_mismatch");
    let members = descriptor["files"].as_array().context("amphion_layout")?;
    ensure!(members.len() + 1 == approved.files.len(), "amphion_layout");
    let mut paths = std::collections::BTreeSet::new();
    for member in members {
        let relative = member["path"].as_str().context("amphion_layout")?;
        ensure!(paths.insert(relative) && relative != "amphionlive.bundle.json"
            && approved.files.iter().any(|pin| pin.path.strip_prefix("amphionlive/") == Some(relative)
                && member["bytes"] == pin.bytes && member["sha256"] == pin.sha256),
            "amphion_pin_mismatch");
    }
    let mut roots = std::collections::BTreeSet::new();
    for (index, role) in ["thinker", "perception", "talker"].into_iter().enumerate() {
        ensure!(descriptor["revisions"][role] == approved.revisions[index], "amphion_revision_mismatch");
        let root = descriptor[format!("{role}_root")].as_str().context("amphion_layout")?;
        let prefix = format!("{root}/");
        ensure!(root == approved.roots[index] && roots.insert(root)
            && paths.iter().any(|path| path.starts_with(&prefix)), "amphion_layout");
    }
    for (field, role) in [("frontend_contract", "frontend"), ("voice_ref", "voice")] {
        let relative = descriptor[field].as_str().context("amphion_contract_mismatch")?;
        ensure!(paths.contains(relative) && approved.files.iter().any(|pin|
            pin.role == role && pin.path.strip_prefix("amphionlive/") == Some(relative)),
            "amphion_contract_mismatch");
    }
    Ok(())
}

// A catalogue revision is not evidence about an already running server.
pub(crate) fn check_running(entry: &acpp_server::ModelEntry, config: &acpp_server::ServerConfig,
    models: &serde_json::Value) -> Result<()>
{
    let mut configured = config.models.iter().filter(|model| model.id == entry.id);
    ensure!(config.backend == acpp_server::Backend::Cuda
        && configured.next() == Some(entry) && configured.next().is_none()
        && entry.family == UNIT && entry.task == "s2s" && entry.mode == acpp_server::Mode::Streaming
        && entry.load_options.is_empty() && entry.session_options.is_empty()
        && entry.default_request_options.is_empty() && entry.output_rate == Some(48_000),
        "amphion_contract_mismatch");
    ensure!(models.get("schema").is_none(), "unknown_schema");
    let mut matching = models["data"].as_array().context("unknown_schema")?.iter()
        .filter(|model| model["id"] == entry.id);
    let model = matching.next().context("model_missing")?;
    ensure!(matching.next().is_none() && model.get("schema").is_none()
        && model["family"] == UNIT && model["task"] == "s2s" && model["mode"] == "streaming"
        && model.get("backend").is_none_or(|backend| backend == "cuda")
        && model.get("output_rate").is_none_or(|rate| rate == 48_000)
        && ["load_options", "session_options", "default_request_options"].iter()
            .all(|key| model.get(*key).is_none_or(|value| value.as_object().is_some_and(|map| map.is_empty())))
        && model["params"].as_array().is_some_and(Vec::is_empty), "amphion_contract_mismatch");
    Ok(())
}

#[cfg(test)]
mod tests;
