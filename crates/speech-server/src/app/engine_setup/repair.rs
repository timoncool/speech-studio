use super::*;
pub(crate) use requirements::Plan as SynthesisPlan;
use requirements::{Plan, State};
use speech_setup::TransferPlan;
use std::cell::Cell;
use std::path::PathBuf;

pub(crate) enum Readiness<'a> {
    Repairable,
    Ready,
    Prepared(&'a [Plan]),
}

fn same_target(old: &Plan, new: &Plan) -> bool {
    old.key == new.key && old.backend == new.backend && old.external_server == new.external_server
        && old.external_identity == new.external_identity && old.isolated == new.isolated
        && old.parts.iter().map(|p| (p.component_id, p.dest_rel, p.bytes, p.pin))
            .eq(new.parts.iter().map(|p| (p.component_id, p.dest_rel, p.bytes, p.pin)))
}

pub(in crate::app) struct Prepared {
    pub(in crate::app) generation: Option<String>,
    data: PathBuf,
    models: PathBuf,
    pub(in crate::app) transfer: TransferPlan,
    choices: Vec<(&'static str, String)>,
    before: Value,
    modes: Vec<Plan>,
}

fn modes(data: &Path, models: &Path, all: &[Component], keys: &[String]) -> Result<Vec<Plan>, DlError> {
    let plans = requirements::requested(data, models, all, keys);
    keys.iter().map(|key| {
        let plan = plans.iter().find(|p| p.key == *key)
            .ok_or_else(|| DlError::new("unknown_requirement", "Unknown synthesis mode".to_string()))?;
        if let Some(reason) = plan.reason {
            return Err(DlError::new("requirement_blocked", format!("{key}: {reason}")));
        }
        let mut plan = plan.clone();
        plan.external_identity = plan.server_identity()?;
        Ok(plan)
    }).collect()
}

impl Plan {
    pub(crate) fn same_installation(&self, other: &Self) -> bool {
        same_target(self, other) && self.verified == other.verified
    }

    pub(crate) fn verified_server(&self, generation: &speech_setup::FileIdentity) -> bool {
        match &self.external_identity {
            Some(expected) => expected == generation,
            None => self.verified.iter().any(|(path, id)| path.starts_with("tools/") && id == generation),
        }
    }

    pub(crate) fn native_files(&self) -> Option<Vec<(String, speech_setup::FileIdentity)>> {
        let library = crate::engines::qwen_tts::LIBRARY;
        let (_, identity) = self.verified.iter().find(|(path, _)| Path::new(path).ends_with(library))?;
        let mut files = vec![(library.to_owned(), identity.clone())];
        for module in self.parts.iter().filter(|part| part.role == "module") {
            let rel = module.dest_rel?;
            files.push(self.verified.iter().find(|(path, _)| path == rel)?.clone());
        }
        Some(files)
    }

    pub(crate) fn targets(data: &Path, models: &Path, keys: &[String]) -> Result<Vec<Self>, String> {
        if keys.is_empty() { return Ok(Vec::new()); }
        check_selection(models, keys)?;
        modes(data, models, &manifest(), keys).map_err(|e| e.detail)
    }

    pub(crate) fn ensure_matching(data: &Path, models: &Path, keys: &[String], expected: &[Self],
        progress: &ProgressCb) -> Result<Vec<Self>, String> {
        ensure_selected(data, models, keys, expected, progress)
    }

    pub(crate) fn preview(data: &Path, models: &Path, key: String) -> Result<Self, String> {
        ready_plans(data, models, &[key], manifest()).map_err(|(_, e)| e)?
            .pop().ok_or_else(|| changed().detail)
    }

    fn server_identity(&self) -> Result<Option<speech_setup::FileIdentity>, DlError> {
        self.external_server.as_ref().map(|path| {
            requirements::executable_identity(path)
                .map_err(|_| DlError::new("requirement_blocked", "external_server_missing"))
        }).transpose()
    }

    pub(crate) fn capture_files(&mut self, transfer: &TransferPlan) -> Result<(), DlError> {
        let server = self.server_identity()?;
        if self.external_identity.is_some() && self.external_identity != server {
            return Err(changed());
        }
        self.external_identity = server;
        self.verified.clear();
        for part in &self.parts {
            if let Some(path) = part.dest_rel {
                self.verified.extend(transfer.identities(path)?);
            }
        }
        Ok(())
    }

    pub(super) fn check_files(&self, data: &Path, models: &Path) -> Result<(), DlError> {
        if self.server_identity()? != self.external_identity {
            return Err(changed());
        }
        for (path, identity) in &self.verified {
            if setup::file_identity(data, models, path)? != *identity {
                return Err(changed());
            }
        }
        Ok(())
    }
}

fn changed() -> DlError {
    DlError::new("requirement_changed", "Synthesis selection changed".to_string())
}

fn mat_selection(models: &Path, transfer: &TransferPlan) -> Result<Option<Value>, DlError> {
    // Multi-file package staging uses file IDs instead of the manifest component ID.
    if !transfer.ids().iter().any(|id| id == "mat-tts-v3")
        && !transfer.pins().iter().any(|pin| pin.dest_rel.contains("/models/mat-tts-v3/")) {
        return Ok(None);
    }
    let selection = models::try_load_selection(models)
        .map_err(|_| DlError::new("selection_invalid", "Cannot read model selection"))?;
    if selection["mat3_openrail"] != "1" {
        return Err(DlError::new("requirement_blocked", "Mat-TTS requires OpenRAIL acceptance"));
    }
    Ok(Some(selection))
}

impl Plan {
    pub(super) fn fingerprint(&self, selection: &Value) -> String {
        let mode = self;
        let pins: Vec<_> = mode.parts.iter().map(|p| {
            (p.component_id, p.dest_rel, p.bytes, p.pin.map(|(sha, extract)| (sha, format!("{extract:?}"))))
        }).collect();
        // Never publish the override path or include transient missing/installed state.
        let mut target = json!([
            mode.key, mode.backend, pins,
            mode.external_server.as_ref().map(|p| p.as_os_str().as_encoded_bytes()),
            mode.external_identity,
            mode.key.starts_with("qwen-").then(|| selection.get("qwen_tts_quant")),
        ]);
        if !mode.isolated.is_empty() {
            target.as_array_mut().unwrap().push(json!(mode.isolated));
        }
        blake3::hash(target.to_string().as_bytes()).to_hex().to_string()
    }
}

impl Prepared {
    pub(in crate::app) fn generation(data: &Path, models: &Path, transfer: TransferPlan, intent: String) -> Self {
        Self { data: data.into(), models: models.into(), transfer, generation: Some(intent),
            choices: Vec::new(), before: Value::Null, modes: Vec::new() }
    }

    pub(in crate::app) fn resume_target(&self) -> Option<String> {
        if self.generation.is_some() { return self.generation.clone(); }
        self.modes.first().map(|mode| mode.fingerprint(&self.before))
    }

    pub(in crate::app) fn full(data: &Path, models: &Path, ids: &[String], activate: bool) -> Result<Self, DlError> {
        Self::from_components(data, models, manifest(), ids, activate)
    }

    pub(super) fn from_components(data: &Path, models: &Path, all: Vec<Component>, ids: &[String], activate: bool) -> Result<Self, DlError> {
        let transfer = TransferPlan::full(data, models, all, ids)?;
        let accepted = mat_selection(models, &transfer)?;
        let mut choices = Vec::new();
        if activate {
            for c in transfer.components().iter().filter(|c| transfer.ids().iter().any(|id| id == c.id)) {
                let slots = setup::component_selection(c.id);
                if !slots.is_empty() && !transfer.status(c).installed && !transfer.earlier(c) {
                    choices.extend(slots);
                }
            }
        }
        let before = if choices.is_empty() { Value::Null }
            else if let Some(selection) = accepted { selection }
            else { models::try_load_selection(models)? };
        Ok(Self { data: data.into(), models: models.into(), transfer, choices, before, modes: Vec::new(), generation: None })
    }

    #[cfg(test)]
    pub(in crate::app) fn requirements(data: &Path, models: &Path, keys: &[String]) -> Result<Self, DlError> {
        Self::from_modes(data, models, manifest(), keys)
    }

    pub(in crate::app) fn from_modes(data: &Path, models: &Path, all: Vec<Component>, keys: &[String]) -> Result<Self, DlError> {
        match prepare_modes(data, models, all, keys)? {
            ModePlan::Transfer(prepared) => Ok(prepared),
            ModePlan::Local(_) => Err(DlError::new("nothing_to_download", t!("downloads-nothing-to-download"))),
        }
    }
}

enum ModePlan {
    Local(Vec<Plan>),
    Transfer(Prepared),
}

// Never synthesize an empty TransferPlan. A fully local Base can skip
// transfer only after all its pins and the actual server have been checked.
fn local_base(plan: &Plan) -> bool {
    let pinned = |role: &str| plan.isolated.iter().any(|pin| pin.0 == role);
    plan.key.starts_with("qwen-base") && plan.state == State::Ready
        && plan.external_server.is_some() && plan.external_identity.is_some()
        && pinned("talker") && pinned("codec") && (!plan.key.starts_with("qwen-base-ru:") || pinned("stress"))
        && plan.parts.iter().all(|p| !p.missing && p.dest_rel.is_none() && (p.role == "server" || pinned(p.role)))
}

#[test]
fn no_transfer_requires_a_complete_verified_base_and_pinned_stress() {
    use requirements::Part;
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("weight");
    std::fs::write(&marker, b"pin").unwrap();
    let identity = speech_setup::opened_identity(&std::fs::File::open(&marker).unwrap()).unwrap();
    let part = |role, component_id, dest_rel| Part {
        role, component_id, dest_rel: Some(dest_rel), bytes: 3, missing: true, external: false, pin: None,
    };
    let initial = Plan {
        submitted_blocks: Vec::new(), target: None, target_id: None, key: "qwen-base-ru:Q4_K_M".into(),
        backend: Some("cpu"), build: None, state: State::Missing, reason: None, verified: Vec::new(),
        parts: vec![
            Part { role: "server", component_id: "audiocpp-cpu", dest_rel: None, bytes: 0, missing: false, external: false, pin: None },
            part("talker", "qwen3-tts", "base"),
            part("codec", "qwen3-tts-engine", "codec"),
            part("stress", "qwen3-tts-ru-stress", "adapter"),
        ],
        download_bytes: 9, external_server: Some(marker.clone()), external_identity: Some(identity), isolated: Vec::new(),
    };
    let mut partial = initial.clone();
    partial.pin_base(|unit, _| Ok((unit == "qwen3-tts").then(|| ("base".into(), marker.clone())))).unwrap();
    assert_eq!(partial.download_bytes, 3);
    assert!(!local_base(&partial));
    partial.parts.last_mut().unwrap().dest_rel = None;
    assert!(!local_base(&partial), "empty addresses are not proof of a local installation");
    assert!(initial.clone().pin_base(|_, _| Err(())).is_err());
    let resolve = |version: &str| {
        let mut plan = initial.clone();
        plan.pin_base(|unit, _| Ok(Some((
            if unit == "qwen3-tts" { "base" } else { version }.to_owned(), marker.clone(),
        )))).unwrap();
        assert_eq!(plan.download_bytes, 0);
        assert!(local_base(&plan));
        plan
    };
    let old = resolve("old");
    let new = resolve("new");
    assert!(!same_target(&old, &new));
    assert_ne!(old.fingerprint(&Value::Null), new.fingerprint(&Value::Null));
    assert!(same_target(&old, &resolve("old")));
    let mut missing = old.clone();
    missing.external_identity = None;
    assert!(!local_base(&missing));
}

fn prepare_modes(data: &Path, models: &Path, all: Vec<Component>, keys: &[String]) -> Result<ModePlan, DlError> {
    let before = models::try_load_selection(models)?;
    if keys.iter().any(|key| key.starts_with("qwen-")) {
        selected_quant(&before)?;
    }
    let modes = modes(data, models, &all, keys)?;
    let addresses: Vec<_> = modes.iter().flat_map(|p| &p.parts)
        .filter_map(|part| part.dest_rel.map(|path| (part.component_id, path))).collect();
    if addresses.is_empty() && !modes.is_empty() && modes.iter().all(local_base) {
        if models::try_load_selection(models)? != before { return Err(changed()); }
        return Ok(ModePlan::Local(modes));
    }
    let transfer = TransferPlan::addressed(data, models, all, &addresses)?;
    Ok(ModePlan::Transfer(Prepared { data: data.into(), models: models.into(), transfer, choices: Vec::new(), before, modes, generation: None }))
}

impl Prepared {
    pub(in crate::app) fn check_admission(&self) -> Result<(), DlError> {
        let _guard = models::selection_writes();
        self.selection()?;
        Ok(())
    }

    fn selection(&self) -> Result<Option<Vec<u8>>, DlError> {
        let accepted = mat_selection(&self.models, &self.transfer)?;
        if self.choices.is_empty() && self.modes.is_empty() {
            return Ok(None);
        }
        let mut current = match accepted {
            Some(selection) => selection,
            None => models::try_load_selection(&self.models)?,
        };
        let qwen = self.modes.iter().any(|p| p.key.starts_with("qwen-"));
        if qwen && current.get("qwen_tts_quant") != self.before.get("qwen_tts_quant") {
            return Err(changed());
        }
        if self.modes.iter().any(|p| p.external_server.is_some() || !p.isolated.is_empty()
            || (p.parts.iter().any(|part| part.role == "server") && std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some()))
            || (!self.modes.is_empty() && ["tts_backend", "local_backend"].iter()
                .any(|slot| current.get(*slot) != self.before.get(*slot))) {
            let keys: Vec<_> = self.modes.iter().map(|p| p.key.clone()).collect();
            let resolved = modes(&self.data, &self.models, self.transfer.components(), &keys)?;
            if self.modes.iter().zip(&resolved).any(|(old, new)| !same_target(old, new)) {
                return Err(changed());
            }
        }
        if self.choices.iter().any(|(slot, _)| current.get(*slot) != self.before.get(*slot)) {
            return Err(changed());
        }
        let mut dirty = false;
        for (slot, value) in &self.choices {
            if current[*slot].as_str() != Some(value.as_str()) {
                current[*slot] = Value::String(value.clone());
                dirty = true;
            }
        }
        if !dirty { return Ok(None); }
        serde_json::to_vec_pretty(&current).map(Some).map_err(|e| DlError::new("io", e.to_string()))
    }

    fn verify(&self) -> Result<(), DlError> {
        if self.modes.is_empty() {
            for c in self.transfer.components().iter().filter(|c| self.transfer.ids().iter().any(|id| id == c.id)) {
                if !self.transfer.status(c).installed {
                    return Err(DlError::new("invalid_installation", c.id.to_owned()));
                }
            }
        } else {
            let keys: Vec<_> = self.modes.iter().map(|p| p.key.clone()).collect();
            let after = modes(&self.data, &self.models, self.transfer.components(), &keys)?;
            for (old, new) in self.modes.iter().zip(after) {
                if new.state != State::Ready || !same_target(old, &new) {
                    return Err(changed());
                }
            }
        }
        Ok(())
    }

    fn intact(&self, plans: &mut [Plan], cancel: &dyn Fn() -> bool) -> Result<bool, DlError> {
        for plan in plans.iter_mut() {
            plan.capture_files(&self.transfer)?;
        }
        if !self.transfer.intact(cancel)? {
            return Ok(false);
        }
        for plan in plans {
            plan.check_files(&self.data, &self.models)?;
        }
        Ok(true)
    }

    pub(super) fn ensure_modes(&self, cancel: &dyn Fn() -> bool, progress: &ProgressCb) -> Result<Vec<Plan>, DlError> {
        let mut verified = self.modes.clone();
        if !verified.iter().all(|p| p.state == State::Ready) || !self.intact(&mut verified, cancel)? {
            progress(json!({ "stage": "download", "msg": t!("setup-fetching-missing") }));
            self.run(cancel, progress)?;
            if !self.intact(&mut verified, cancel)? {
                return Err(changed());
            }
        }
        let _guard = models::selection_writes();
        self.selection()?;
        self.verify()?;
        Ok(verified)
    }

    pub(in crate::app) fn run(&self, cancel: &dyn Fn() -> bool, progress: &ProgressCb) -> Result<Value, DlError> {
        self.run_with(cancel, progress, || Ok(()))
    }

    pub(in crate::app) fn run_with(
        &self, cancel: &dyn Fn() -> bool, progress: &ProgressCb, before_commit: impl FnOnce() -> Result<(), DlError>,
    ) -> Result<Value, DlError> {
        self.check_admission()?;
        let activated = Cell::new(false);
        setup::fetch_plan(&self.transfer, cancel, progress, || {
            let guard = models::selection_writes();
            let bytes = self.selection()?;
            activated.set(bytes.is_some());
            Ok((bytes, guard))
        }, || self.verify().and_then(|_| before_commit()), |_| ())?;
        if activated.get() {
            models::apply_faces_backend(&self.models);
        }
        if self.transfer.ids().iter().any(|id| id.starts_with("onnxruntime")) {
            crate::app::point_ort(&self.data);
        }
        if !self.modes.is_empty() {
            return Ok(Value::Null);
        }
        let overall = status_from(&self.data, &self.models, self.transfer.components());
        let results: Vec<_> = overall.components.iter().filter(|c| self.transfer.ids().contains(&c.id))
            .map(|c| json!({"id": c.id, "installed": c.installed, "missing": c.missing})).collect();
        Ok(json!({"components": results, "ready": overall.ready}))
    }
}

fn selected_quant(selection: &Value) -> Result<&'static str, DlError> {
    let quants = crate::engines::qwen_tts::QUANTS;
    match selection.get("qwen_tts_quant") {
        None => Ok(quants[0].0),
        Some(value) => quants.iter().map(|entry| entry.0)
            .find(|quant| Some(*quant) == value.as_str()).ok_or_else(changed),
    }
}

fn check_selection(models: &Path, keys: &[String]) -> Result<(), String> {
    let selection = models::try_load_selection(models).map_err(|e| e.to_string())?;
    for key in keys.iter().filter(|k| k.starts_with("qwen-")) {
        let quant = selected_quant(&selection).map_err(|e| e.detail)?;
        if key.split_once(':').map(|(_, q)| q) != Some(quant) {
            return Err(changed().detail);
        }
    }
    Ok(())
}

pub(super) fn ready_plans(data: &Path, models: &Path, keys: &[String], all: Vec<Component>)
    -> Result<Vec<Plan>, (&'static str, String)> {
    check_selection(models, keys).map_err(|e| ("model_missing", e))?;
    let prepared = prepare_modes(data, models, all, keys).map_err(|e| {
        let code = if e.detail.ends_with("backend_unavailable") { "no_device" } else { "model_missing" };
        (code, e.detail)
    })?;
    let prepared = match prepared {
        ModePlan::Local(plans) => {
            jobs::check_cancelled().map_err(|e| ("model_missing", e))?;
            return Ok(plans);
        }
        ModePlan::Transfer(prepared) => prepared,
    };
    let mut plans = prepared.modes.clone();
    check_plans(&plans, Readiness::Ready)?;
    let ctl = jobs::current();
    let cancel = || ctl.as_ref().is_some_and(|c| c.is_cancelled());
    if !prepared.intact(&mut plans, &cancel).map_err(|e| ("model_missing", e.detail))? {
        return Err(("model_missing", t!("render-model-changed")));
    }
    prepared.selection().map_err(|e| ("model_missing", e.detail))?;
    Ok(plans)
}

pub(crate) fn check_requirements(
    data: &Path, models: &Path, keys: &[String], readiness: Readiness<'_>,
) -> Result<Vec<Plan>, (&'static str, String)> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    if matches!(readiness, Readiness::Ready) {
        return ready_plans(data, models, keys, manifest());
    }
    check_selection(models, keys).map_err(|e| ("model_missing", e))?;
    let plans = modes(data, models, &manifest(), keys).map_err(|e| {
        let code = if e.detail.ends_with("backend_unavailable") { "no_device" } else { "model_missing" };
        (code, e.detail)
    })?;
    if let Readiness::Prepared(expected) = &readiness {
        for plan in expected.iter().filter(|p| keys.contains(&p.key)) {
            plan.check_files(data, models).map_err(|e| ("model_missing", e.detail))?;
        }
    }
    check_plans(&plans, readiness)?;
    Ok(plans)
}

pub(super) fn check_plans(plans: &[Plan], readiness: Readiness<'_>) -> Result<(), (&'static str, String)> {
    for plan in plans {
        if plan.state == State::Missing && matches!(readiness, Readiness::Repairable) {
            continue;
        }
        if plan.state != State::Ready {
            let missing: Vec<_> = plan.parts.iter().filter(|p| p.missing).map(|p| p.role).collect();
            return Err(("model_missing", format!("{}: {}", plan.key, missing.join(", "))));
        }
        if let Readiness::Prepared(expected) = &readiness {
            if !expected.iter().any(|old| same_target(old, plan)) {
                return Err(("model_missing", changed().detail));
            }
        }
    }
    Ok(())
}

fn ensure_selected(data: &Path, models: &Path, keys: &[String], expected: &[Plan],
    progress: &ProgressCb) -> Result<Vec<Plan>, String> {
    jobs::check_cancelled()?;
    if keys.is_empty() { return Ok(Vec::new()); }
    let _permit = crate::model_storage::writer(data).map_err(|e| e.detail)?;
    let prepared = prepare_modes(data, models, manifest(), keys).map_err(|e| e.detail)?;
    check_selection(models, keys)?;
    let plans = match &prepared {
        ModePlan::Local(plans) => plans,
        ModePlan::Transfer(prepared) => &prepared.modes,
    };
    if plans.iter().any(|plan| !expected.iter().any(|old| same_target(old, plan))) {
        return Err(changed().detail);
    }
    let prepared = match prepared {
        ModePlan::Local(plans) => {
            jobs::check_cancelled()?;
            return Ok(plans);
        }
        ModePlan::Transfer(prepared) => prepared,
    };
    let ctl = jobs::current();
    let cancel = || ctl.as_ref().is_some_and(|c| c.is_cancelled());
    let verified = prepared.ensure_modes(&cancel, progress).map_err(|e| {
        if e.code == setup::CANCELLED { jobs::CANCELLED.to_owned() } else { e.detail }
    })?;
    jobs::check_cancelled()?;
    Ok(verified)
}
