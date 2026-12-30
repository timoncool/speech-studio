//! A trainer is executable code, not a model and not a generic CLI. A signed
//! archive still has to match the local, qualified invocation and output ABI.
use super::Registry;
use anyhow::{ensure, Result};
use speech_setup::package_catalogue::{self as pkg, Extract, FileRule, Kind, Root, Training};
use speech_setup::voxcpm_runner::{bundle, ABI, MODEL_REVISION, RUNNER, VERSION};

pub(crate) const VARIANT: &str = "cuda13-sm89";
const PROTOCOL: &str = "voxr-voxcpm2";

fn training() -> Training {
    Training { base_revision: MODEL_REVISION.into(), quant: "q8_0".into(),
        resume_schema: 1, outputs: vec!["lora-ab-qv-v1".into()] }
}

fn qualified_version(version: &str) -> bool {
    if version == VERSION { return true }
    version.strip_prefix("0.14.0-r").is_some_and(|r|
        !r.starts_with('0') && r.bytes().all(|c| c.is_ascii_digit()) && r.parse::<u32>().is_ok())
}


pub(in crate::components) fn register(registry: &mut Registry, doc: &pkg::Catalogue) {
    if !speech_setup::voxcpm_runner::SUPPORTED || registry.host.backend != "cuda13" { return; }
    for file in doc.files().iter().filter(|file| bundle(file)) {
        registry.register(Some(RUNNER), Kind::Trainer, "tools", PROTOCOL, ABI, VARIANT, FileRule {
            role: "bundle".into(), root: Root::Tools, path: file.path.clone(), extract: Extract::Flat,
            members: file.contents.iter().map(|m| (m.path.clone(), m.role.clone())).collect(),
        });
        registry.host.adapters.last_mut().expect("just registered").training = Some(training());
    }
}

pub(in crate::components) fn check(plan: &pkg::Plan<'_>) -> Result<()> {
    for entry in &plan.units {
        if entry.unit_id != RUNNER && entry.kind != Kind::Trainer { continue; }
        let b = &entry.build;
        ensure!(entry.unit_id == RUNNER && entry.kind == Kind::Trainer && entry.family == "tools"
            && entry.protocol == PROTOCOL && entry.abi == ABI && qualified_version(entry.version)
            && b.os == "windows" && b.arch == "x86_64" && b.backend == "cuda13" && b.variant == VARIANT
            && b.requirements.training.as_ref() == Some(&training()) && b.requirements.min_driver.is_some()
            && b.needs.is_empty() && b.roles.len() == 1 && plan.units.len() == 1
            && plan.files.len() == 1 && bundle(plan.files[0]), "unsupported_trainer");
    }
    Ok(())
}
