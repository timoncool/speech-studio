//! The signed trainer runs from the selected isolated generation. An untrusted
//! review.json, loose executable or stale generation can never create a service.
use super::*;
use crate::app::component_sessions::{JobSnapshot, Sessions};
use crate::components::packages::Selection as Package;
use speech_setup::voxcpm_runner::MODEL_ID;

fn current(repo: &Path, models: &Path) -> Result<JobSnapshot> {
    Sessions::pin_live(repo, models).map_err(|_| Reason::ProfileChanged)
}

fn package(job: &JobSnapshot) -> Result<(Package, String)> {
    job.training_asset(RUNNER).map_err(|_| Reason::InvalidArchive)?
        .ok_or(Reason::MissingRunnerComponent)
}

fn matches(release: &Release, selection: &Package) -> bool {
    let ([file], [choice]) = (selection.files(), selection.choices()) else { return false; };
    choice.unit_id == RUNNER && choice.kind == speech_setup::package_catalogue::Kind::Trainer
        && choice.abi == release.abi && choice.version == release.version
        && file.sha256 == release.archive.sha256 && file.bytes == release.archive.size
        && file.path.rsplit('/').next() == Some(release.archive.name)
        && file.contents.len() == release.members().count()
        && release.members().all(|pin| file.contents.iter().any(|m|
            m.path == pin.name && m.bytes == pin.size && m.sha256 == pin.sha256))
}

/// Called at most once during managed startup. Keep pins for the application's
/// lifetime, like the other signed setup entries; polling only compares them.
#[cfg(windows)]
fn from_selection(selection: &Package) -> Result<Release> {
    let ([file], [choice]) = (selection.files(), selection.choices()) else { return Err(Reason::InvalidRelease) };
    let keep = |s: &str| -> &'static str { Box::leak(s.to_owned().into_boxed_str()) };
    let pin = |member: &speech_setup::package_catalogue::Member| Pin {
        name: keep(&member.path), sha256: keep(&member.sha256), size: member.bytes,
    };
    let program = |name: &str| file.contents.iter().find(|m| m.role == "program" && m.path == name)
        .map(pin).ok_or(Reason::InvalidRelease);
    let release = Release {
        archive: Pin { name: keep(file.path.rsplit('/').next().ok_or(Reason::InvalidArchive)?),
            size: file.bytes, sha256: keep(&file.sha256) },
        revision: REVISION, version: keep(&choice.version), abi: keep(&choice.abi),
        programs: [program(FINETUNE)?, program(CLONE)?],
        libraries: file.contents.iter().filter(|m| m.role == "library").map(pin).collect(),
        notices: file.contents.iter().filter(|m| matches!(m.role.as_str(), "notice" | "license")).map(pin).collect(),
        cpu_qualified: false, can_train: true, can_compare: true, can_warm_start: true,
    };
    release.build()?;
    matches(&release, selection).then_some(release).ok_or(Reason::InvalidRelease)
}

#[cfg(windows)]
pub(crate) fn bind(state: &mut crate::AppState) -> anyhow::Result<()> {
    use crate::voices::{voxcpm_adapter::Library, voxcpm_runs::Challenge};
    if !voxcpm_runner::SUPPORTED || state.voxcpm.is_some() { return Ok(()); }
    let job = state.sessions.pin()?;
    let Some((selection, _)) = job.training_asset(RUNNER)? else { return Ok(()) };
    let release = from_selection(&selection).map_err(|error| anyhow::anyhow!("{error:?}"))?;
    let authority = crate::platform::credentials::voxr_registry::load(&state.repo_root)?;
    let library = Library::new(&state.repo_root, authority.publication, authority.library, authority.producer);
    state.bind_voxcpm(library, MODEL_ID.into(), release, Challenge::Native(authority.producer))
        .map_err(anyhow::Error::msg)
}

pub(super) fn inspect(repo: &Path, models: &Path, component: &Component,
    release: &Release, verify: bool) -> Result<Kit> {
    let job = current(repo, models)?;
    let (selection, generation) = package(&job)?;
    if !matches(release, &selection) { return Err(Reason::ProfileChanged); }
    let mut kit = Kit { release: release.clone(), build: release.build()?, model_component: component.id,
        directories: Vec::new(), files: Vec::new() };
    let repo = std::path::absolute(repo).map_err(|_| Reason::InvalidPath)?;
    let parent = format!("{generation}/tools/{RUNNER}/{}", release.archive.sha256);
    let dir = directory(&repo, &parent, Role::Archive, &mut kit)?;
    // The generation receipt covers exactly the expanded members. Setup's
    // transitional zip receipt does not belong beside executables here.
    for item in fs::read_dir(&dir).map_err(|e| file_error(Role::Archive, e))? {
        let name = item.map_err(|e| file_error(Role::Archive, e))?.file_name();
        let name = name.to_str().ok_or(Reason::InvalidPath)?;
        if !release.members().any(|p| p.name == name) {
            return Err(if name.to_ascii_lowercase().ends_with(".dll") { Reason::UnexpectedLibrary } else { Reason::InvalidArchive });
        }
    }
    for &p in &release.programs {
        kit.add(&dir, if p.name == FINETUNE { Role::Finetune } else { Role::Clone }, p, verify)?;
    }
    for &p in &release.libraries { kit.add(&dir, Role::Library, p, verify)?; }
    for &p in &release.notices { kit.add(&dir, Role::Notice, p, verify)?; }
    let base = voxcpm_runner::MODEL.dest_rel;
    let (root, relative) = match job.training_asset(MODEL_ID).map_err(|_| Reason::MissingModelPin)? {
        Some((_, key)) => (repo, format!("{key}/{base}")),
        None => (models.canonicalize().map_err(|e| file_error(Role::ModelWithVae, e))?,
            base.strip_prefix("models/").ok_or(Reason::InvalidPath)?.into()),
    };
    let (folder, name) = relative.rsplit_once('/').unwrap_or(("", &relative));
    if name != MODEL.name { return Err(Reason::MissingModelPin); }
    let parent = directory(&root, folder, Role::ModelWithVae, &mut kit)?;
    if !verify && !speech_setup::generation_intact(&parent.join(MODEL.name), MODEL.sha256)
        .map_err(|e| file_error(Role::ModelWithVae, std::io::Error::other(e.to_string())))?
    {
        return Err(Reason::DigestMismatch(Role::ModelWithVae));
    }
    kit.add(&parent, Role::ModelWithVae, MODEL, verify)?;
    Ok(kit)
}

/// Keep both selections busy during launch, inference/training and final checks.
/// JobSnapshot retains acquired leases until the last copy has gone away.
pub(crate) fn hold(repo: &Path, models: &Path, release: &Release) -> Result<JobSnapshot> {
    let job = current(repo, models)?;
    let (selection, _) = package(&job)?;
    if !matches(release, &selection) { return Err(Reason::ProfileChanged); }
    job.acquire(RUNNER).map_err(|_| Reason::InvalidArchive)?;
    if job.training_asset(MODEL_ID).map_err(|_| Reason::MissingModelPin)?.is_some() {
        job.acquire(MODEL_ID).map_err(|_| Reason::MissingModelPin)?;
    }
    Ok(job)
}
