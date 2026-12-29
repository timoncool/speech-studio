use super::*;
use crate::app::component_sessions::{Action, Request};
use crate::components::packages::{Selection, Snapshot};
use crate::model_storage;
use serde_json::json;

#[derive(Deserialize)]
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

fn resolve(snapshot: &Snapshot, request: &Request) -> anyhow::Result<Selection> {
    let backend = if matches!(request.variant.as_str(), "cpu" | "q8_0") {
        acpp_server::asset::Build::Cpu
    } else {
        speech_setup::build::build()
    };
    snapshot.resolve(backend, std::slice::from_ref(&request.unit_id),
        &[(request.unit_id.clone(), request.release_id.clone())].into(),
        [(request.unit_id.clone(), request.variant.clone())].into())
}

impl Downloads {
    pub(crate) fn package_job(&self, id: &str) -> Result<bool, DlError> {
        Ok(self.snapshot()?.queue.items.iter().any(|job| job.id == id
            && job.resume_target.as_deref().is_some_and(|s| s.starts_with("generation:"))))
    }

    pub(crate) fn package(&self, target: Target, folder: Option<&Path>) -> Result<Option<DownloadJob>, DlError> {
        if target.digest.len() != 64 || !target.digest.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            || [&target.unit_id, &target.release_id, &target.variant].iter().any(|s| s.trim().is_empty())
            || folder.is_some() && (!target.offline || !matches!(target.action, Action::Install | Action::Repair | Action::Update)) {
            return Err(invalid());
        }
        let snapshot = Snapshot::current();
        if hex(&snapshot) != target.digest { return Err(DlError::new("digest_changed", "Catalogue changed")); }
        let release = snapshot.units().and_then(|units| units.iter().find(|u| u.unit_id == target.unit_id))
            .and_then(|unit| unit.releases.iter().find(|r| r.release_id == target.release_id)).ok_or_else(invalid)?;
        if !release.builds.iter().any(|b| b.variant == target.variant) { return Err(invalid()); }
        let request = Request { unit_id: target.unit_id, release_id: target.release_id, variant: target.variant,
            digest: snapshot.digest(), action: target.action, offline: target.offline };
        let root = &self.inner.repo_root;
        let _permit = model_storage::writer(root)?;
        let plan = model_storage::sessions(root).prepare(request.clone()).map_err(failure)?;
        if request.action == Action::Update {
            let status = serde_json::to_value(plan.status().map_err(failure)?).map_err(|_| invalid())?;
            if status["held"] == true { return Err(DlError::new("held", "Package held")); }
        }
        if let Some(folder) = folder {
            let _mutation = self.begin_mutation(None)?;
            let selection = resolve(&snapshot, &request).map_err(failure)?;
            let stage = tempfile::tempdir_in(&self.inner.models_root)?;
            speech_setup::TransferPlan::stage_offline(folder, stage.path(), selection.files()).map_err(|e| {
                if e.code == "disk_space" { e } else { DlError::new("offline_import_failed", "Invalid package files") }
            })?;
            plan.import_from_dir(stage.path()).map_err(failure)?;
            Ok(None)
        } else {
            plan.execute(self).map_err(failure)
        }
    }
}

pub(crate) fn rows(root: &Path) -> anyhow::Result<Vec<Value>> {
    let snapshot = Snapshot::current();
    let mut rows = Vec::new();
    let Some(units) = snapshot.units() else { return Ok(rows) };
    let sessions = model_storage::sessions(root);
    let digest = hex(&snapshot);
    for unit in units {
        let mut available = Vec::new();
        let mut keys = std::collections::BTreeMap::new();
        for release in &unit.releases {
            let mut variants = std::collections::BTreeSet::new();
            for build in &release.builds {
                if !variants.insert(&build.variant) { continue; }
                let request = Request { unit_id: unit.unit_id.clone(), release_id: release.release_id.clone(),
                    variant: build.variant.clone(), digest: snapshot.digest(), action: Action::Install, offline: true };
                let Ok(selection) = resolve(&snapshot, &request) else { continue };
                let plan = sessions.prepare(request)?;
                let status = serde_json::to_value(plan.status()?)?;
                let key = status["available"].as_str().ok_or_else(|| anyhow::anyhow!("missing generation key"))?;
                keys.insert(key.to_owned(), release.release_id.clone());
                available.push((release, build, selection, status));
            }
        }
        for (release, build, selection, status) in available {
            let name = |key: &Value| key.as_str().and_then(|k| keys.get(k));
            let selected = name(&status["selected"]);
            let installed = status["verified"] == true;
            let held = status["held"] == true;
            let current = status["selected"] == status["available"];
            let running = status["in_use"].as_array().and_then(|keys| keys.iter().find_map(name));
            let busy = status["in_use"].as_array().is_some_and(|keys| !keys.is_empty());
            let mut actions = Vec::new();
            if !installed { actions.push(Action::Install); }
            if !held && selected.is_some_and(|id| unit.releases.iter().any(|r| &r.release_id == id && r.order < release.order)) {
                actions.push(Action::Update);
            }
            if installed && !current {
                actions.push(Action::Select);
                if status["previous"] == status["available"] { actions.push(Action::Rollback); }
                if running != Some(&release.release_id) { actions.push(Action::Repair); }
            }
            if current { actions.push(if held { Action::Unhold } else { Action::Hold }); }
            let dependencies: Vec<_> = selection.choices().iter().filter(|c| c.unit_id != unit.unit_id)
                .map(|c| json!({"unitId":c.unit_id,"releaseId":c.release_id,"variant":c.variant})).collect();
            rows.push(json!({
                "unitId":unit.unit_id, "kind":unit.kind, "family":unit.family, "label":unit.label,
                "digest":digest, "releaseId":release.release_id, "version":release.version,
                "variant":build.variant, "backend":build.backend,
                "installedReleaseId":installed.then_some(&release.release_id), "selectedReleaseId":selected,
                "runningReleaseId":running, "previousReleaseId":name(&status["previous"]),
                "held":held, "busy":busy, "restartRequired":status["restart_required"],
                "reason":release.reason, "downloadBytes":selection.bytes(),
                "dependencies":dependencies, "actions":actions
            }));
        }
    }
    Ok(rows)
}
