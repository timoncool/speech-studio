use super::*;
use crate::app::component_sessions::{Action, Request};
use crate::components::packages::Snapshot;
use crate::model_storage;
use serde_json::json;

#[cfg(test)]
mod identities;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Coordinates<'a> {
    unit_id: &'a str,
    release_id: &'a str,
    variant: &'a str,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Target {
    unit_id: String,
    release_id: String,
    variant: String,
    digest: String,
    action: Action,
    offline: bool,
}

fn hex(snapshot: &Snapshot) -> String {
    snapshot.digest().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn invalid() -> DlError {
    DlError::new("invalid_request", "Invalid package request")
}

fn failure(error: anyhow::Error) -> DlError {
    let code = match error.to_string().as_str() {
        "busy" => "busy",
        "disk_space" => "disk_space",
        "digest_changed" => "digest_changed",
        "held" => "held",
        "not_installed" => "not_installed",
        "rollback_unavailable" => "rollback_unavailable",
        "selection_changed" => "selection_changed",
        "offline_missing" => "offline_missing",
        "offline_import_failed" => "offline_import_failed",
        "dependency_busy" => "dependency_busy",
        _ => "package_incompatible",
    };
    DlError::new(code, code)
}

fn language_unit<'a>(units: &'a [String], preferred: Option<&str>, active: impl Fn(&str) -> bool) -> Option<&'a str> {
    if let Some(id) = units.iter().find(|id| Some(id.as_str()) == preferred) {
        return (!active(id)).then_some(id);
    }
    if units.iter().any(|id| active(id)) { return None; }
    units.iter().find(|id| id.as_str() == crate::app::component_sessions::tinyasr::FILE_MODEL)
        .or_else(|| units.first()).map(String::as_str)
}

#[test]
fn one_language_pack_per_request() {
    let units = vec!["first".to_string(), "second".to_string()];
    assert_eq!(language_unit(&units, None, |_| false), Some("first"));
    assert_eq!(language_unit(&units, Some("second"), |_| false), Some("second"));
    assert_eq!(language_unit(&units, Some("other"), |s| s == "second"), None);
    assert_eq!(language_unit(&[], None, |_| false), None);
}

#[test]
fn tinyasr_interface_language_on_first_use() {
    let _guard = crate::i18n::test_language("zh");
    let (_, units) = crate::app::tinyasr_options("auto");
    assert_eq!(language_unit(&units, None, |_| false), Some("tinyasr-zh"));
    assert_eq!(language_unit(&units, None, |id| id == "tinyasr-zh"), None);
    assert_eq!(crate::app::tinyasr_options("zh-CN").1, units);
    crate::i18n::set_language("fr").unwrap();
    assert_eq!(language_unit(&crate::app::tinyasr_options("").1, None, |_| false), Some("tinyasr-fr-de"));
    assert_eq!(language_unit(&crate::app::tinyasr_options("en").1, None, |_| false), Some("tinyasr-en-ru-uk"));
    crate::i18n::set_language("en").unwrap();
}

impl Downloads {
    /// Seed the same verified generation used by the catalogue. Never replace a selected update.
    pub(crate) fn seed_recognizer(&self) -> Result<(), DlError> {
        use crate::app::component_sessions::tinyasr::{FILE_MODEL, FIRST_REVISION};
        let root = &self.inner.repo_root;
        let starter = root.join("starter");
        if !starter.is_dir() { return Ok(()); }
        let sessions = model_storage::sessions(root);
        if sessions.selected_release(FILE_MODEL, "q4_0").is_some() { return Ok(()); }
        let target = Target {
            unit_id: FILE_MODEL.into(), release_id: FIRST_REVISION.into(), variant: "q4_0".into(),
            digest: hex(&sessions.catalogue()), action: Action::Install, offline: true,
        };
        self.package(target.clone(), Some(&starter))?;
        self.package(Target { action: Action::Select, ..target }, None)?;
        Ok(())
    }

    // Called only by an actual recognition request, never by catalogue or capability probes.
    pub(crate) async fn prepare_language(&self, lang: &str, engine: &str) -> Result<(), String> {
        let dl = self.clone();
        let lang = lang.to_owned();
        let engine = engine.to_owned();
        let prepared = tokio::task::spawn_blocking(move || {
            let selection = crate::engines::models::try_load_selection(&dl.inner.models_root)
                .map_err(|e| e.to_string())?;
            if !crate::app::recognition::tinyasr_requested(&selection, &engine) { return Ok(None); }
            let (_, units) = crate::app::tinyasr_options(&lang);
            let sessions = model_storage::sessions(&dl.inner.repo_root);
            let preferred = selection["tinyasr_pack"].as_str();
            let Some(unit) = language_unit(&units, preferred, |id| sessions.selected_release(id, "q4_0").is_some()) else {
                return Ok(None);
            };
            let snapshot = sessions.catalogue();
            let release = snapshot.units().and_then(|list| list.iter().find(|u| u.unit_id == unit))
                .and_then(|u| u.releases.iter().filter(|r| !r.withdrawn && r.builds.iter().any(|b| b.variant == "q4_0"))
                    .max_by_key(|r| r.order)).ok_or("missing_release")?;
            let target = Target { unit_id: unit.to_owned(), release_id: release.release_id.clone(),
                variant: "q4_0".into(), digest: hex(&snapshot), action: Action::Install, offline: false };
            let job = dl.package(target.clone(), None).map_err(|e| e.code.to_string())?;
            Ok::<_, String>(Some((target, job)))
        }).await.map_err(|e| e.to_string())??;
        let Some((target, job)) = prepared else { return Ok(()); };
        if let Some(job) = job {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let snapshot = self.snapshot().map_err(|e| e.code.to_string())?;
                let item = snapshot.queue.items.iter().find(|j| j.id == job.id && j.attempt == job.attempt)
                    .ok_or("download_interrupted")?;
                match item.status {
                    DownloadStatus::Queued | DownloadStatus::Downloading => continue,
                    DownloadStatus::Completed => break,
                    _ => return Err(format!("TinyASR: {:?}", item.status)),
                }
            }
        }
        let dl = self.clone();
        tokio::task::spawn_blocking(move || {
            let sessions = model_storage::sessions(&dl.inner.repo_root);
            if sessions.selected_release(&target.unit_id, "q4_0").is_none() {
                dl.package(Target { action: Action::Select, offline: true, ..target }, None)
                    .map_err(|e| e.code.to_string())?;
            }
            Ok(())
        }).await.map_err(|e| e.to_string())?
    }

    pub(crate) fn package_job(&self, id: &str) -> Result<bool, DlError> {
        Ok(self.snapshot()?.queue.items.iter().any(|job| job.id == id
            && job.resume_target.as_deref().is_some_and(|s| s.starts_with("generation:"))))
    }

    pub(crate) fn package(&self, target: Target, folder: Option<&Path>) -> Result<Option<DownloadJob>, DlError> {
        self.package_for(target, folder, None)
    }

    pub(crate) fn package_for(&self, target: Target, folder: Option<&Path>, window: Option<uuid::Uuid>)
        -> Result<Option<DownloadJob>, DlError>
    {
        if target.digest.len() != 64 || !target.digest.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            || [&target.unit_id, &target.release_id, &target.variant].iter().any(|s| s.trim().is_empty())
            || folder.is_some() && (!target.offline || !matches!(target.action, Action::Install | Action::Repair | Action::Update)) {
            return Err(invalid());
        }
        let root = &self.inner.repo_root;
        let sessions = model_storage::sessions(root);
        let snapshot = sessions.catalogue();
        if hex(&snapshot) != target.digest { return Err(DlError::new("digest_changed", "Catalogue changed")); }
        let release = snapshot.units().and_then(|units| units.iter().find(|u| u.unit_id == target.unit_id))
            .and_then(|unit| unit.releases.iter().find(|r| r.release_id == target.release_id)).ok_or_else(invalid)?;
        if !release.builds.iter().any(|b| b.variant == target.variant) { return Err(invalid()); }
        let request = Request { unit_id: target.unit_id, release_id: target.release_id, variant: target.variant,
            digest: snapshot.digest(), action: target.action, offline: target.offline };
        let _permit = model_storage::writer(root)?;
        let plan = sessions.prepare(request.clone()).map_err(failure)?;
        if request.action == Action::Update {
            let status = serde_json::to_value(plan.status().map_err(failure)?).map_err(|_| invalid())?;
            if status["held"] == true { return Err(DlError::new("held", "Package held")); }
        }
        if let Some(folder) = folder {
            let _mutation = self.begin_mutation(None)?;
            let selection = plan.selection();
            let stage = tempfile::tempdir_in(&self.inner.models_root)?;
            speech_setup::TransferPlan::stage_offline(folder, stage.path(), selection.files()).map_err(|e| {
                if e.code == "disk_space" { e } else { DlError::new("offline_import_failed", "Invalid package files") }
            })?;
            plan.import_from_dir(stage.path()).map_err(failure)?;
            Ok(None)
        } else {
            plan.execute_for(self, window).map_err(failure)
        }
    }
}

pub(crate) fn repository(url: &str) -> Option<String> {
    let mut parts = url.strip_prefix("https://")?.split('/');
    let host = parts.next()?;
    let owner = parts.next()?;
    let project = parts.next()?;
    if !matches!(host, "github.com" | "huggingface.co") ||
        [owner, project].iter().any(|s| s.is_empty() || matches!(*s, "." | "..") ||
            !s.bytes().all(|x| x.is_ascii_alphanumeric() || b"._-".contains(&x))) { return None; }
    Some(format!("https://{host}/{owner}/{project}"))
}

#[test]
fn repository_links_never_expose_download_queries() {
    assert_eq!(repository("https://huggingface.co/team/project/resolve/main/file?download=1").as_deref(), Some("https://huggingface.co/team/project"));
    assert!(repository("https://github.com.example/team/repo").is_none());
    assert!(repository("https://github.com/a/..").is_none());
}

pub(crate) fn rows(root: &Path) -> anyhow::Result<Vec<Value>> {
    let sessions = model_storage::sessions(root);
    let snapshot = sessions.catalogue();
    let mut rows = Vec::new();
    let Some(units) = snapshot.units() else { return Ok(rows) };
    let digest = hex(&snapshot);
    let mut available = Vec::new();
    let mut keys = std::collections::BTreeMap::new();
    for unit in units {
        for release in &unit.releases {
            let mut variants = std::collections::BTreeSet::new();
            for build in &release.builds {
                if !variants.insert(&build.variant) { continue; }
                let request = Request { unit_id: unit.unit_id.clone(), release_id: release.release_id.clone(),
                    variant: build.variant.clone(), digest: snapshot.digest(), action: Action::Install, offline: true };
                let plan = match sessions.prepare(request) {
                    Ok(plan) => plan,
                    Err(error) if error.to_string() == "digest_changed" => return Err(error),
                    Err(_) => continue,
                };
                let status = serde_json::to_value(plan.status()?)?;
                if status["verified"] == true {
                    let coordinates = Coordinates {
                        unit_id: &unit.unit_id, release_id: &release.release_id, variant: &build.variant,
                    };
                    anyhow::ensure!(keys.insert(plan.generation().to_owned(), coordinates).is_none(), "duplicate_generation");
                }
                available.push((unit, release, plan, status));
            }
        }
    }
    for (unit, release, plan, status) in available {
        let selection = plan.selection();
        let (_, build) = selection.choices().iter().zip(selection.builds())
            .find(|(choice, _)| choice.unit_id == unit.unit_id)
            .ok_or_else(|| anyhow::anyhow!("missing_unit"))?;
        let source = selection.files().iter()
            .filter(|file| build.roles.iter().any(|role| role.file_id == file.file_id))
            .max_by_key(|file| file.bytes)
            .and_then(|file| repository(&file.url));
        let name = |key: &Value| key.as_str().and_then(|k| keys.get(k));
        let selected = name(&status["selected"]);
        let previous = name(&status["previous"]);
        let local = |target: &&Coordinates| target.unit_id == unit.unit_id;
        let selected_id = selected.filter(local).map(|target| target.release_id);
        let installed = status["verified"] == true;
        let damaged = status["damaged"] == true;
        let download_bytes = if installed { 0 } else if damaged { selection.bytes() } else {
            selection.bytes().checked_sub(plan.local_bytes()?).ok_or_else(|| anyhow::anyhow!("invalid_size"))?
        };
        let held = status["held"] == true;
        let current = status["selected"] == status["available"];
        let in_use = status["in_use"].as_array().ok_or_else(|| anyhow::anyhow!("missing_in_use"))?;
        let mut seen = std::collections::BTreeSet::new();
        let running: Vec<_> = in_use.iter().filter_map(name)
            .filter(|target| seen.insert((target.unit_id, target.release_id, target.variant))).collect();
        let busy = !in_use.is_empty();
        let mut actions = Vec::new();
        if damaged {
            if !busy { actions.push(Action::Repair); }
        } else {
            if !installed { actions.push(Action::Install); }
            if !held && selected_id.is_some_and(|id| unit.releases.iter().any(|r| r.release_id == id && r.order < release.order)) {
                actions.push(Action::Update);
            }
            if installed && !current {
                actions.push(Action::Select);
                if status["previous"] == status["available"] { actions.push(Action::Rollback); }
                if !in_use.contains(&status["available"]) { actions.push(Action::Repair); }
            }
            if current { actions.push(if held { Action::Unhold } else { Action::Hold }); }
        }
        let dependencies: Vec<_> = selection.choices().iter().filter(|c| c.unit_id != unit.unit_id)
            .map(|c| json!({"unitId":c.unit_id,"releaseId":c.release_id,"variant":c.variant})).collect();
        rows.push(json!({
            "unitId":unit.unit_id, "kind":unit.kind, "family":unit.family, "label":unit.label,
            "digest":digest, "releaseId":release.release_id, "version":release.version,
            "variant":build.variant, "backend":build.backend, "order":release.order, "source":source,
            "os":std::env::consts::OS, "arch":std::env::consts::ARCH,
            "installedReleaseId":installed.then_some(&release.release_id), "selectedReleaseId":selected_id,
            "runningReleaseId":running.iter().copied().find(local).map(|target| target.release_id),
            "previousReleaseId":previous.filter(local).map(|target| target.release_id),
            "selected":selected, "previous":previous, "running":running,
            "held":held, "busy":busy, "damaged":damaged, "restartRequired":status["restart_required"],
            "reason":release.reason, "downloadBytes":download_bytes,
            "dependencies":dependencies, "actions":actions
        }));
    }
    Ok(rows)
}
