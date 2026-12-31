
/// Какие блоки озвучивать: `ids` — эти (нет — все), `from` — начиная с этого (Play until end), `force` — и готовые
/// (новый дубль), иначе только `pending`, `stale` и `failed`.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Scope {
    pub ids: Option<Vec<String>>,
    pub from: Option<String>,
    pub force: bool,
    /// Повтор с теми же параметрами: сид дубля, по которому повторяют.
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(skip)]
    pub(super) selection: Option<std::sync::Arc<QueuedSelection>>,
    #[serde(skip)]
    pub(super) submitted: SynthesisTargets,
    #[serde(skip)]
    pub(super) execution_text: Option<std::sync::Arc<std::collections::HashMap<String, String>>>,
    #[serde(skip)]
    pub(super) deferred: std::collections::HashSet<String>,
    #[serde(skip)]
    pub(super) prepared_components: std::collections::BTreeSet<&'static str>,
    #[serde(skip)]
    pub(super) late_stress: std::sync::OnceLock<()>,
}

const QUEUED_MODEL_CHANGED: &str = "speech: queued render selection changed";
const QUEUED_UNAVAILABLE: &str = "speech: unavailable queued engine: ";

fn custom_higgs_missing() -> String {
    format!("{QUEUED_UNAVAILABLE}{}", t!("render-higgs-model-custom-missing", path = "Higgs Audio v3"))
}

fn present_selection_error(error: String) -> String {
    if error == QUEUED_MODEL_CHANGED {
        t!("render-model-changed")
    } else if let Some(detail) = error.strip_prefix(QUEUED_UNAVAILABLE) {
        detail.to_string()
    } else {
        error
    }
}

pub(super) fn checked_diagnostic(p: &SpeechPaths, engine: &str, error: String) -> String {
    use crate::engines::qwen_tts;
    let workspace = p.workspace.to_string_lossy();
    let mut message = if workspace.is_empty() {
        error
    } else {
        error.replace(workspace.as_ref(), "workspace").replace(&workspace.replace('\\', "/"), "workspace")
    };
    // Cloud phrases also run local preparation (dictionary, stress and tokenizer).
    {
        if let Some(exe) = std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").filter(|path| !path.is_empty()) {
            message = message.replace(exe.to_string_lossy().as_ref(), "audiocpp_server");
        }
        let mut redact = |root: &Path, label: &str| {
            let root = root.to_string_lossy();
            if !root.is_empty() {
                message = message.replace(root.as_ref(), label).replace(&root.replace('\\', "/"), label);
            }
        };
        if engine.is_empty() || qwen_tts::is_engine(engine) {
            redact(&qwen_tts::dir(&p.models_root), "Qwen3-TTS");
        }
        redact(&p.voices_dir, "voices");
        redact(&crate::engines::acpp::reference_cache(&p.repo_root), "higgs-refs");
        redact(&p.models_root, "models");
        redact(&p.repo_root.join("tools"), "tools");
        redact(&p.repo_root.join("logs"), "logs");
        redact(&p.repo_root.join("dictionaries"), "dictionaries");
        if p.repo_root.parent().is_some() {
            redact(&p.repo_root, "studio");
        }
    }
    let temp = std::env::temp_dir();
    if temp.parent().is_some() {
        let root = temp.to_string_lossy();
        message = message.replace(root.as_ref(), "temp").replace(&root.replace('\\', "/"), "temp");
    }
    message
}

// Only the host API returns translated errors. Recognize them once, independently
// of the current UI language and the bounded diagnostic translation history.
fn model_conflict(error: &str) -> bool {
    use fluent_templates::{static_loader, Loader};

    static_loader! {
        static MESSAGES = {
            locales: "../speech-i18n/locales",
            fallback_language: "en",
            customise: |bundle| bundle.set_use_isolating(false),
        };
    }
    static CONFLICTS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        crate::i18n::LANGUAGES.iter().map(|code| {
            let language = code.parse().expect("interface language");
            MESSAGES.lookup(&language, "render-model-changed")
        }).collect()
    });
    use crate::engines::qwen_tts::{ENGINE, ENGINE_STRESS};
    error == "voice_source_changed" || CONFLICTS.iter().any(|message| message == error)
        || [ENGINE, ENGINE_STRESS].iter().any(|id| {
            ["server configuration does not match ", "quantisation changed from ", "missing from the server catalogue"]
                .iter().any(|reason| error.contains(&format!("{id}: {reason}")))
        })
}

#[derive(PartialEq)]
struct RenderChoice {
    engine: String,
    base_talker: bool,
    backend: Option<&'static str>,
    tag: Option<String>,
    higgs_dir: Option<PathBuf>,
    custom_higgs: Option<String>,
    requested_quant: Option<String>,
}

impl RenderChoice {
    fn lock_verified(
        p: &SpeechPaths, choices: &[&RenderChoice],
    ) -> Result<Option<std::sync::MutexGuard<'static, ()>>, String> {
        if choices.is_empty() {
            return Ok(None);
        }
        let guard = crate::engines::models::selection_writes();
        for &choice in choices {
            if Self::read(p, &choice.engine, choice.base_talker)? != *choice {
                return Err(QUEUED_MODEL_CHANGED.into());
            }
        }
        Ok(Some(guard))
    }

    fn uses_settings(engine: &str) -> bool {
        use crate::engines::{audio8, qwen_tts, supertonic};
        matches!(engine, "higgs" | supertonic::ENGINE | audio8::ENGINE | VOXCPM | "index_tts2") || qwen_tts::is_engine(engine)
    }

    fn read(p: &SpeechPaths, engine: &str, base_talker: bool) -> Result<Self, String> {
        use crate::engines::{models, qwen_tts};
        let mut choice = Self {
            engine: engine.into(), base_talker, backend: None, tag: None, higgs_dir: None, custom_higgs: None,
            requested_quant: None,
        };
        if !Self::uses_settings(engine) {
            return Ok(choice);
        }
        let settings = models::try_load_selection(&p.models_root).map_err(|_| QUEUED_MODEL_CHANGED.to_string())?;
        choice.backend = Some(models::server_choice(&p.models_root, "tts_backend"));
        if engine == "higgs" {
            if let Some(value) = settings.get("higgs_model") {
                let name = value.as_str().ok_or_else(|| QUEUED_MODEL_CHANGED.to_string())?;
                if name != "none" {
                    choice.custom_higgs = Some(name.to_owned());
                    choice.requested_quant = settings.get("tts").and_then(Value::as_str).map(str::to_owned);
                    // A custom tag comes from the watched files, never from the built-in quant.
                    return Ok(choice);
                }
            }
            let (dir, mut quant) = models::resolve_tts(&p.models_root, &settings);
            choice.higgs_dir = Some(dir);
            // Discovery may return a neighbouring quant when the requested one is offline.
            if std::env::var_os("SPEECH_STUDIO_HIGGS_MODEL").is_none() {
                if let Some(requested) = settings.get("tts").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    quant = requested.to_string();
                    choice.higgs_dir = Some(p.models_root.join(format!("higgs-{quant}")));
                }
            }
            choice.tag = Some(format!("{engine}:{quant}"));
        } else if qwen_tts::is_engine(engine) {
            let quant = models::qwen_quant(&p.models_root);
            if settings.get("qwen_tts_quant").is_some_and(|v| v.as_str() != Some(quant.as_str())) {
                return Err(QUEUED_MODEL_CHANGED.to_string());
            }
            choice.tag = Some(format!("{engine}:{quant}"));
        }
        Ok(choice)
    }

    fn preset(project: &SpeechProject, b: &Block) -> Option<String> {
        use crate::engines::qwen_tts;
        if project.engine_of(b) != qwen_tts::ENGINE {
            return None;
        }
        static PRESETS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
            crate::engines::get(qwen_tts::ENGINE).expect("registered Qwen engine")
                .presets.iter().map(|p| p.id.to_string()).collect()
        });
        match project.voice_of(b) {
            Some(voice) => PRESETS.contains(&voice).then_some(voice),
            None => PRESETS.first().cloned(),
        }
    }

    fn base_talker(project: &SpeechProject, b: &Block) -> bool {
        use crate::engines::qwen_tts;
        let engine = project.engine_of(b);
        engine == qwen_tts::ENGINE_STRESS || (engine == qwen_tts::ENGINE && Self::preset(project, b).is_none())
    }

    fn with_fixed_backend<T>(&self, p: &SpeechPaths, render: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let verify = || {
            crate::jobs::check_cancelled()?;
            let _settings = crate::engines::models::selection_writes();
            if Self::read(p, &self.engine, self.base_talker)? != *self {
                return Err(QUEUED_MODEL_CHANGED.to_string());
            }
            Ok(())
        };
        verify()?;
        let _binding = FixedBackend(FIXED_BACKEND.replace(self.backend));
        let result = render();
        if result.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED || e.starts_with(crate::jobs::ENGINE_STUCK)) {
            return result;
        }
        verify()?;
        result.map_err(|error| if error.contains(QUEUED_MODEL_CHANGED) || model_conflict(&error) {
            QUEUED_MODEL_CHANGED.into()
        } else {
            error
        })
    }
}

#[derive(Default)]
pub(super) struct QueuedSelection {
    blocks: BTreeMap<String, std::sync::Arc<RenderChoice>>,
    dormant: BTreeMap<String, (String, bool)>,
    choices: BTreeMap<(String, bool), std::sync::Arc<RenderChoice>>,
    offline_higgs_tag: Option<String>,
    vox_source: std::sync::OnceLock<VoxSource>,
    snapshots: BTreeMap<(String, Option<String>), std::sync::OnceLock<(PathBuf, tts_host::RenderSnapshot)>>,
}

impl std::fmt::Debug for QueuedSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueuedSelection").field("blocks", &self.blocks.len()).finish()
    }
}

impl QueuedSelection {
    #[cfg(test)]
    fn capture(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Result<Self, String> {
        let selected = Self::capture_scope(p, project, blocks, &[])?;
        if !selected.custom_sources_available(project, blocks) {
            return Err(QUEUED_MODEL_CHANGED.into());
        }
        Ok(selected)
    }

    fn captured_higgs(&self) -> Option<&tts_host::RenderSnapshot> {
        self.snapshots.get(&("higgs".into(), None))?.get().map(|(_, snapshot)| snapshot)
    }

    fn custom_higgs(&self) -> Option<&str> {
        self.choices.values().find_map(|choice| choice.custom_higgs.as_deref())
    }

    // A discovery tag may establish that an existing recording is ready.
    // It must never replace the requested tag in the host or publication checks.
    fn discover_higgs_readiness(&self, p: &SpeechPaths) -> Option<String> {
        let choice = self.choices.values().find(|choice| choice.engine == "higgs")?;
        if let Some(custom) = &choice.custom_higgs {
            return crate::engines::models::custom_higgs::status(&json!({"higgs_model": custom}))
                .map(|_| "higgs:!unavailable".into());
        }
        let requested = choice.requested_quant.as_deref()
            .or_else(|| choice.tag.as_deref()?.strip_prefix("higgs:"));
        let (_, quant) = crate::engines::models::resolve_tts(&p.models_root, &json!({"tts": requested}));
        let discovery = format!("higgs:{quant}");
        (choice.tag.as_ref() != Some(&discovery)).then_some(discovery)
    }

    fn higgs_readiness_tag(&self, p: &SpeechPaths) -> Option<&str> {
        // Losing an admitted checkpoint cannot make a neighbouring take ready.
        let tag = self.offline_higgs_tag.as_deref()?;
        if self.captured_higgs().is_some() {
            return None;
        }
        // Discovery can justify a skip only while the same fallback is still current.
        (self.discover_higgs_readiness(p).as_deref() == Some(tag)).then_some(tag)
    }

    fn custom_sources_available(&self, project: &SpeechProject, blocks: &[(usize, &Block)]) -> bool {
        if !blocks.iter().any(|(_, b)| project.engine_of(b) == "higgs") {
            return true;
        }
        self.custom_higgs().is_none_or(|custom| {
            crate::engines::models::custom_higgs::status(&json!({"higgs_model": custom})).is_none()
        })
    }

    fn capture_scope(p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)], ids: &[String]) -> Result<Self, String> {
        let mut selected = Self::default();
        let identity = |b: &Block| (project.engine_of(b).to_string(), RenderChoice::base_talker(project, b));
        let active: BTreeMap<_, _> = blocks.iter().map(|(_, b)| (b.id.clone(), identity(b))).collect();
        let addressed: std::collections::HashSet<_> = ids.iter().collect();
        for b in project.blocks().filter(|b| addressed.contains(&b.id) && !active.contains_key(&b.id)) {
            selected.dormant.insert(b.id.clone(), identity(b));
        }
        let required: std::collections::BTreeSet<_> = active.values().cloned().collect();
        let dormant: std::collections::BTreeSet<_> = selected.dormant.values().cloned().collect();
        let settings = required.union(&dormant).any(|key| RenderChoice::uses_settings(&key.0))
            .then(crate::engines::models::selection_writes);
        for key in required.union(&dormant) {
            match RenderChoice::read(p, &key.0, key.1) {
                Ok(choice) => { selected.choices.insert(key.clone(), std::sync::Arc::new(choice)); }
                Err(error) if required.contains(key) => return Err(error),
                // Invalid dormant choices remain unavailable if later activated.
                Err(_) => continue,
            }
        }
        selected.offline_higgs_tag = selected.discover_higgs_readiness(p);
        // Snapshot capture takes the same lock. Dormant choices share the
        // settings generation but must not require installed weights.
        drop(settings);
        for (id, key) in active {
            selected.blocks.insert(id, selected.choices[&key].clone());
        }
        // RenderSnapshot includes the speaker. Keep each permitted CustomVoice preset
        // so that changing speakers never requires accepting a new live backend.
        for (key, choice) in &selected.choices {
            if choice.tag.is_none() && choice.custom_higgs.is_none() {
                continue;
            }
            let presets = if choice.engine == crate::engines::qwen_tts::ENGINE && !choice.base_talker {
                let engine = crate::engines::get(&choice.engine).ok_or_else(|| QUEUED_MODEL_CHANGED.to_string())?;
                engine.presets.iter().map(|preset| Some(preset.id.to_string())).collect::<Vec<_>>()
            } else {
                vec![None]
            };
            for preset in presets {
                // Qwen's files can still be repaired. Capture the host only under the prepared plan,
                // not under a preview binding for each possible speaker.
                if !required.contains(key) || crate::engines::qwen_tts::is_engine(&choice.engine)
                    || (choice.custom_higgs.is_some() && selected.offline_higgs_tag.is_some())
                {
                    selected.snapshots.entry((choice.engine.clone(), preset)).or_default();
                    continue;
                }
                let snapshot = tts_host::RenderSnapshot::capture(&p.models_root, &choice.engine, preset.clone());
                // Offline weights do not invalidate a ready take. An empty slot must
                // pass readiness and selection checks before the first use.
                let slot = match snapshot {
                    Ok(Some(snapshot)) => std::sync::OnceLock::from((p.models_root.clone(), snapshot)),
                    Ok(None) => return Err(QUEUED_MODEL_CHANGED.to_string()),
                    Err(error) if model_conflict(&error) => return Err(QUEUED_MODEL_CHANGED.to_string()),
                    Err(_) => std::sync::OnceLock::new(),
                };
                selected.snapshots.insert((choice.engine.clone(), preset), slot);
            }
        }
        for ((engine, preset), slot) in &selected.snapshots {
            if let Some((_, snapshot)) = slot.get() {
                snapshot.verify(engine, preset.clone(), &snapshot.tag()).map_err(|error| {
                    if error == crate::jobs::CANCELLED { error } else { QUEUED_MODEL_CHANGED.to_string() }
                })?;
            }
        }
        selected.verify(p, project, blocks)?;
        Ok(selected)
    }

    fn choice(&self, project: &SpeechProject, b: &Block) -> Result<&RenderChoice, String> {
        let engine = project.engine_of(b);
        let base = RenderChoice::base_talker(project, b);
        let expected = match self.blocks.get(&b.id) {
            Some(choice) => choice,
            None => {
                let key = (engine.to_string(), base);
                if self.dormant.get(&b.id).is_some_and(|original| original != &key) {
                    return Err(QUEUED_MODEL_CHANGED.to_string());
                }
                self.choices.get(&key).ok_or_else(|| QUEUED_MODEL_CHANGED.to_string())?
            }
        };
        if expected.engine != engine || expected.base_talker != base {
            return Err(QUEUED_MODEL_CHANGED.to_string());
        }
        Ok(expected)
    }

    fn check_engine(&self, project: &SpeechProject, b: &Block, scope: &Scope) -> Result<(), String> {
        let Some(original) = self.blocks.get(&b.id) else { return Ok(()) };
        if b.hidden || original.engine == project.engine_of(b) || sp::says_nothing(&b.text) {
            return Ok(());
        }
        // Reassignment must not hide a forced local repeat behind cloud protection.
        if !scope.protects_approval(b, &original.engine) || !keep_approval(project, b, scope) {
            return Err(QUEUED_MODEL_CHANGED.to_string());
        }
        Ok(())
    }

    fn required_choices(&self, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Result<Vec<&RenderChoice>, String> {
        let mut required = BTreeMap::new();
        for &(_, b) in blocks {
            let choice = self.choice(project, b)?;
            if choice.backend.is_some() {
                required.insert((&choice.engine, choice.base_talker), choice);
            }
        }
        Ok(required.into_values().collect())
    }

    fn verify(&self, p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Result<(), String> {
        let required = self.required_choices(project, blocks)?;
        drop(RenderChoice::lock_verified(p, &required)?);
        if required.iter().any(|choice| choice.custom_higgs.is_some()) {
            if let Some(selected) = self.captured_higgs() {
                selected.verify("higgs", None, &selected.tag()).map_err(|e| {
                    if e == crate::jobs::CANCELLED { e } else { QUEUED_MODEL_CHANGED.to_string() }
                })?;
            }
        }
        Ok(())
    }

    // The execution plan already passed speech projection. Reconcile identities
    // without preparing every paragraph again for every phrase of the book.
    fn execution_blocks<'a>(&self, project: &'a SpeechProject, scope: &Scope) -> Result<Vec<(usize, &'a Block)>, String> {
        let explicit = scope.ids.as_ref().map(|ids| ids.iter().collect::<std::collections::HashSet<_>>());
        let mut started = scope.from.is_none();
        let mut blocks = Vec::new();
        for (index, b) in project.blocks().enumerate() {
            started |= scope.from.as_ref() == Some(&b.id);
            if !started || b.hidden || explicit.as_ref().is_some_and(|ids| !ids.contains(&b.id))
                || scope.execution_text.as_ref().is_some_and(|plan| !plan.contains_key(&b.id))
            {
                continue;
            }
            self.check_engine(project, b, scope)?;
            let changed = scope.execution_text.as_ref().and_then(|plan| plan.get(&b.id)) != Some(&b.text);
            if !keep_approval(project, b, scope) && !(changed && sp::silent_for(project, b)) {
                blocks.push((index, b));
            }
        }
        Ok(blocks)
    }

    fn verify_dispatch(&self, p: &SpeechPaths, project: &SpeechProject, scope: &Scope) -> Result<(), String> {
        let mut blocks = self.execution_blocks(project, scope)?;
        self.verify(p, project, &blocks)?;
        blocks.retain(|(_, b)| !scope.deferred.contains(&b.id));
        if blocks.iter().any(|(_, b)| crate::engines::is_cloud(project.engine_of(b))) {
            self.require_local_engines(p, project, &blocks)?;
        }
        Ok(())
    }

    fn require_local_engines(&self, p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Result<(), String> {
        let local: Vec<_> = blocks.iter().copied().filter(|(_, b)| !crate::engines::is_cloud(project.engine_of(b))).collect();
        if local.is_empty() {
            return Ok(());
        }
        let ready = self.ready(p, project, &local).and_then(|()| {
            match engines_not_ready(p, project, &local, Some(self)) {
                Some((_, error)) => Err(error),
                None => Ok(()),
            }
        });
        crate::jobs::check_cancelled()?;
        self.verify(p, project, &local)?;
        ready.map_err(|e| {
            if e == QUEUED_MODEL_CHANGED || e == crate::jobs::CANCELLED || e.starts_with(crate::jobs::ENGINE_STUCK) || e.starts_with(QUEUED_UNAVAILABLE) {
                e
            } else {
                format!("{QUEUED_UNAVAILABLE}{e}")
            }
        })
    }

    fn ready(&self, p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)]) -> Result<(), String> {
        self.verify_snapshots(p, project, blocks, true, &[])
    }

    fn verify_snapshots(
        &self, p: &SpeechPaths, project: &SpeechProject, blocks: &[(usize, &Block)],
        require_installed: bool, modes: &[crate::app::SynthesisPlan],
    ) -> Result<(), String> {
        let mut checked = std::collections::HashSet::new();
        for &(_, b) in blocks {
            let choice = self.choice(project, b)?;
            if choice.custom_higgs.is_some() && !self.custom_sources_available(project, blocks) {
                self.verify(p, project, blocks)?;
                return Err(custom_higgs_missing());
            }
            if choice.tag.is_none() && choice.custom_higgs.is_none() {
                continue;
            }
            let preset = RenderChoice::preset(project, b);
            if checked.insert((&choice.engine, preset.clone())) {
                let capture = || {
                    if choice.custom_higgs.is_some() {
                        if let Some(selected) = self.captured_higgs() {
                            return Ok(Some(JobSnapshot::Host(selected.clone())));
                        }
                    }
                    tts_host::RenderSnapshot::capture(&p.models_root, project.engine_of(b), preset)
                        .map(|selected| selected.map(JobSnapshot::Host))
                };
                let snapshot = if crate::engines::qwen_tts::is_engine(&choice.engine) && !modes.is_empty() {
                    render_prepared(p, &mode_keys(p, project, &[(0, b)]), modes, capture)
                } else {
                    capture()
                };
                // At execution, report unavailable weights on the affected block.
                if !require_installed && snapshot.as_ref().is_err_and(|e| {
                    !model_conflict(e) && e != crate::jobs::CANCELLED && !e.starts_with(crate::jobs::ENGINE_STUCK)
                }) {
                    continue;
                }
                self.check_attempt(p, project, b, &snapshot)?;
            }
        }
        self.verify(p, project, blocks)
    }

    fn check_attempt(&self, p: &SpeechPaths, project: &SpeechProject, b: &Block,
        snapshot: &Result<Option<JobSnapshot>, String>) -> Result<(), String> {
        self.verify(p, project, &[(0, b)])?;
        let choice = self.choice(project, b)?;
        match snapshot {
            Ok(Some(JobSnapshot::Vox { source, .. })) => self.check_vox(source),
            Ok(Some(JobSnapshot::Host(actual))) => {
                let tag = choice.tag.clone().unwrap_or_else(|| actual.tag());
                let preset = render_preset(project, b);
                let verify = |snapshot: &tts_host::RenderSnapshot| {
                    snapshot.verify(project.engine_of(b), preset.clone(), &tag).map_err(|e| {
                        if e == crate::jobs::CANCELLED { e } else { QUEUED_MODEL_CHANGED.to_string() }
                    })
                };
                verify(actual)?;
                if choice.tag.is_none() && choice.custom_higgs.is_none() {
                    return Ok(());
                }
                self.verify(p, project, &[(0, b)])?;
                let slot = self.snapshots.get(&(choice.engine.clone(), preset.clone())).ok_or_else(|| QUEUED_MODEL_CHANGED.to_string())?;
                // Revalidate both observers against the same selection; a tag alone does not identify a model root.
                let (root, expected) = slot.get_or_init(|| (p.models_root.clone(), actual.clone()));
                if root != &p.models_root {
                    return Err(QUEUED_MODEL_CHANGED.into());
                }
                verify(expected)
            }
            Ok(None) if choice.tag.is_none() && choice.custom_higgs.is_none() && choice.engine != VOXCPM => Ok(()),
            Ok(None) => Err(QUEUED_MODEL_CHANGED.to_string()),
            Err(e) if model_conflict(e) => Err(QUEUED_MODEL_CHANGED.to_string()),
            Err(e) if e == crate::jobs::CANCELLED || e.starts_with(crate::jobs::ENGINE_STUCK) => Err(e.clone()),
            Err(_) if choice.engine == "higgs" => {
                Err(t!("render-higgs-model-missing", path = "Higgs GGUF"))
            }
            Err(e) => Err(checked_diagnostic(p, &choice.engine, e.clone())),
        }
    }

    fn check_vox(&self, source: &VoxSource) -> Result<(), String> {
        if self.vox_source.get_or_init(|| source.clone()) != source {
            return Err(QUEUED_MODEL_CHANGED.into());
        }
        Ok(())
    }

    fn identity(&self, batch: &mut KeyBatch<'_>, b: &Block) -> Result<KeyIdentity, String> {
        let choice = self.choice(batch.project, b)?;
        if let Some(tag) = &choice.tag {
            batch.engines.insert(choice.engine.clone(), tag.clone());
        } else if choice.custom_higgs.is_some() {
            if let Some(selected) = self.captured_higgs() {
                batch.engines.insert(choice.engine.clone(), selected.tag());
            }
        }
        if choice.engine == VOXCPM {
            self.check_vox(batch.vox.source(batch.paths)?)?;
            batch.vox.voice(batch.paths, batch.project, b)?;
        }
        Ok(batch.identity(b, None))
    }
}

impl Scope {
    // Only an explicitly forced retake can depend on which engine is selected.
    fn protects_approval(&self, block: &Block, engine: &str) -> bool {
        sp::active_approved(block) && (crate::engines::is_cloud(engine)
            || !self.force || !self.ids.as_ref().is_some_and(|ids| ids.contains(&block.id)))
    }

    fn includes(&self, project: &SpeechProject, block: &Block) -> bool {
        self.ids.as_ref().is_none_or(|ids| ids.contains(&block.id)) && self.from.as_ref().is_none_or(|from| {
            project.blocks().skip_while(|b| &b.id != from).any(|b| b.id == block.id)
        })
    }
}

pub(super) type SynthesisTargets = std::sync::Arc<[crate::app::SynthesisPlan]>;

/// Запрос озвучки, вставший в очередь, пока проект озвучивается.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Queued {
    pub n: u64,
    pub scope: Scope,
    pub added: u64,
    #[serde(skip)]
    targets: SynthesisTargets,
}

/// Очереди озвучки по проектам. `None` — задача проекта уже заканчивается: новые запросы ставятся новой задачей.
pub static QUEUE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Option<Vec<Queued>>>>> = std::sync::LazyLock::new(Default::default);

pub fn queue_of(pid: &str) -> Vec<Queued> {
    QUEUE.lock().map(|q| q.get(pid).cloned().flatten().unwrap_or_default()).unwrap_or_default()
}

/// Встать в очередь работающей задачи проекта; `None` — задачи нет или она уже заканчивается.
pub(super) fn try_queue(pid: &str, scope: &Scope, targets: &SynthesisTargets) -> Option<u64> {
    let mut q = QUEUE.lock().ok()?;
    let list = q.get_mut(pid)?.as_mut()?;
    let n = list.iter().map(|x| x.n).max().unwrap_or(0) + 1;
    list.push(Queued { n, scope: scope.clone(), added: sp::now(), targets: targets.clone() });
    Some(n)
}

pub fn unqueue(pid: &str, n: Option<u64>) -> usize {
    let Ok(mut q) = QUEUE.lock() else { return 0 };
    let Some(Some(list)) = q.get_mut(pid) else { return 0 };
    let before = list.len();
    list.retain(|x| n.is_some_and(|n| x.n != n));
    before - list.len()
}

/// Whether project `pid` is being voiced now.
pub fn voicing(pid: &str) -> bool {
    QUEUE.lock().is_ok_and(|q| q.contains_key(pid))
}

thread_local! {
    static FIXED_BACKEND: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static DISPATCH: std::cell::RefCell<Option<std::sync::Arc<QueuedDispatch>>> = const { std::cell::RefCell::new(None) };
    /// Сид повтора «с теми же параметрами» для текущей задачи.
    static REPEAT_SEED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

struct FixedBackend(Option<&'static str>);

impl Drop for FixedBackend {
    fn drop(&mut self) {
        FIXED_BACKEND.set(self.0);
    }
}

struct QueuedDispatch {
    paths: SpeechPaths,
    pid: String,
    scope: Scope,
    stopped: std::sync::OnceLock<String>,
}

pub(crate) struct DispatchBinding(Option<std::sync::Arc<QueuedDispatch>>);

impl Drop for DispatchBinding {
    fn drop(&mut self) {
        DISPATCH.set(self.0.take());
    }
}

fn with_dispatch<T>(
    p: &SpeechPaths, pid: &str, scope: Option<&Scope>, send: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let dispatch = scope.filter(|scope| scope.selection.is_some()).map(|scope| std::sync::Arc::new(QueuedDispatch {
        paths: p.clone(), pid: pid.into(), scope: scope.clone(), stopped: std::sync::OnceLock::new(),
    }));
    let _binding = DispatchBinding(DISPATCH.replace(dispatch.clone()));
    let result = send();
    if !result.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED || e.starts_with(crate::jobs::ENGINE_STUCK)) {
        if let Some(error) = dispatch.as_ref().and_then(|d| d.stopped.get()) {
            return Err(error.clone());
        }
    }
    result
}

impl SpeechPaths {
    pub(crate) fn cache_reference(
        wav: &Path, encode: impl FnOnce(&Path) -> Result<(), String>, transcript: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let dir = wav.parent().ok_or("reference has no directory")?;
        let staging = Self::queued_guard()?;
        let staged = tempfile::Builder::new().suffix(".wav").tempfile_in(dir)
            .map_err(|e| e.to_string())?.into_temp_path();
        drop(staging);
        encode(&staged)?;
        let _publication = Self::queued_guard()?;
        transcript()?;
        staged.persist(wav).map_err(|e| e.error.to_string())
    }

    pub(crate) fn check_dispatch() -> Result<(), String> {
        Self::queued_guard().map(drop)
    }

    // Google workers must inherit the order, including its shared stop condition.
    pub(crate) fn dispatch_worker() -> impl FnOnce() -> DispatchBinding + Send {
        let dispatch = DISPATCH.with_borrow(Clone::clone);
        move || DispatchBinding(DISPATCH.replace(dispatch))
    }

    pub(crate) fn queued_guard() -> Result<Option<std::sync::MutexGuard<'static, ()>>, String> {
        let Some(dispatch) = DISPATCH.with_borrow(Clone::clone) else { return Ok(None) };
        crate::jobs::check_cancelled()?;
        if let Some(error) = dispatch.stopped.get() {
            return Err(error.clone());
        }
        let check = || {
            let p = &dispatch.paths;
            let scope = &dispatch.scope;
            let selection = scope.selection.as_ref().expect("checked dispatch");
            let fresh = crate::speech::load(&p.workspace, &dispatch.pid)?;
            selection.verify_dispatch(p, &fresh, scope)?;
            let active = selection.execution_blocks(&fresh, scope)?;
            let choices = selection.required_choices(&fresh, &active)?;
            let guard = RenderChoice::lock_verified(p, &choices)?;
            crate::jobs::check_cancelled()?;
            if let Some(error) = dispatch.stopped.get() {
                return Err(error.clone());
            }
            Ok(guard)
        };
        check().map_err(|error| dispatch.stopped.get_or_init(|| error).clone())
    }

    pub(crate) fn queued_backend(models_root: &Path) -> Result<Option<std::sync::MutexGuard<'static, ()>>, String> {
        let Some(expected) = FIXED_BACKEND.get() else { return Ok(None) };
        let guard = crate::engines::models::selection_writes();
        crate::jobs::check_cancelled()?;
        if crate::engines::models::try_load_selection(models_root).is_err()
            || crate::engines::models::server_choice(models_root, "tts_backend") != expected
        {
            return Err(QUEUED_MODEL_CHANGED.into());
        }
        Ok(Some(guard))
    }
}

fn render_local_attempt(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, attempt: u32,
    entries: &[crate::text::pron_dict::Entry], selected: Option<&JobSnapshot>,
) -> Result<(Vec<f32>, Value, Take), String> {
    // Own and continuation references are job-private snapshots, not project WAV caches.
    SpeechPaths::check_dispatch()?;
    synth_local(p, pid, project, b, attempt, entries, None, selected)
}

/// Озвучить один блок `count` дублями и записать их в проект; номера новых дублей. Ошибка — в блок.
fn voice_block(p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, progress: &dyn Fn(Value)) -> Result<Vec<u32>, String> {
    voice_block_in_scope(p, pid, id, count, source, progress, None)
}

fn voice_block_in_scope(p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, progress: &dyn Fn(Value), scope: Option<&Scope>) -> Result<Vec<u32>, String> {
    render_series(p, pid, id, count, source, progress, scope, &mut BTreeMap::new())
}

struct RenderSeries {
    block: Block,
    higgs: Option<HiggsPlan>,
    // The modern key of the takes this series makes, not the compatibility key it may replace.
    key: String,
}

fn unchanged_series(block: &Block, before: &Block) -> bool {
    same_selection(block, before) && block.error == before.error
        && block.direction == before.direction && block.engine == before.engine
        && block.voice == before.voice && block.lang == before.lang && block.params == before.params
        && block.takes.len() == before.takes.len()
        && before.takes.iter().all(|take| same_recording(block, take))
}

impl RenderSeries {
    fn current(&self, block: &Block, key: &str) -> bool {
        self.key == key && unchanged_series(block, &self.block)
    }
}

fn render_series(
    p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, progress: &dyn Fn(Value),
    scope: Option<&Scope>, series: &mut BTreeMap<String, RenderSeries>,
) -> Result<Vec<u32>, String> {
    const DISCARDED: &str = "speech: superseded render";
    // A superseded take is a successful skip only if the remaining order
    // still matches. In particular, publication may have discarded the last take.
    let superseded = |made: Vec<u32>| {
        if let Some(scope) = scope {
            if let Some(queued) = &scope.selection {
                crate::jobs::check_cancelled()?;
                let fresh = crate::speech::load(&p.workspace, pid)?;
                queued.verify(p, &fresh, &queued.execution_blocks(&fresh, scope)?)?;
            }
        }
        Ok(made)
    };
    let mut made = Vec::new();
    let ids = [id.to_string()];
    let dir = p.workspace.join(pid);
    let mut installed = std::collections::BTreeSet::<&'static str>::new();
    while made.len() < count as usize {
        crate::jobs::check_cancelled()?;
        let revision = crate::app::project_revision_at(&dir)?;
        let project = crate::speech::load(&p.workspace, pid)?;
        if let Some(scope) = scope {
            if let Some(selection) = &scope.selection {
                if let Some(b) = project.blocks().find(|b| b.id == id && scope.includes(&project, b)) {
                    selection.check_engine(&project, b, scope)?;
                }
            }
        }
        let Some((_, b)) = speech_selection(p, &project, &ids)?.render.pop() else { return superseded(made) };
        if let Some(scope) = scope {
            if !scope.includes(&project, b) || keep_approval(&project, b, scope) {
                return superseded(made);
            }
            if let Some(queued) = &scope.selection {
                queued.choice(&project, b)?;
            }
        }
        let selection = scope.and_then(|s| s.selection.as_deref());
        let expected = series.get(id);
        if expected.is_some_and(|series| !unchanged_series(b, &series.block))
            || (source == "retry" && !auto_select(b))
            || (scope.is_none() && sp::active_approved(b))
        {
            return superseded(made);
        }
        if let (Some(queued), Some(scope)) = (selection, scope) {
            if project.engine_of(b) == "higgs" && !scope.force && made.is_empty() && source != "retry" {
                if let Some(tag) = queued.higgs_readiness_tag(p) {
                    let mut batch = KeyBatch::new(p, &project)?;
                    batch.engines.insert("higgs".into(), tag.into());
                    if !needs_synthesis(&project, b, &batch.key(b, None), scope) {
                        return superseded(made);
                    }
                }
            }
        }
        let higgs = expected.and_then(|state| state.higgs.clone()).or_else(|| plan_higgs(p, &project, b));
        let observed = higgs.as_ref().and_then(|plan| plan.as_ref().ok());
        let check_higgs = || verify_higgs(observed, &project, b).map_err(|error| {
            if selection.is_some() && model_conflict(&error) { QUEUED_MODEL_CHANGED.to_string() } else { error }
        });
        check_higgs()?;
        let mut batch = KeyBatch::prepared(p, &project, observed)?;
        let (mut identity, mut snapshot) = if let Some(plan) = &higgs {
            (batch.identity(b, None), plan.clone().map(|host| Some(JobSnapshot::Host(host))))
        } else {
            batch.attempt_identity(b)
        };
        if project.engine_of(b) == VOXCPM {
            snapshot.as_ref().map_err(Clone::clone)?;
        }
        if let Some(selection) = selection {
            if let Err(error) = selection.check_attempt(p, &project, b, &snapshot) {
                if snapshot.is_ok() || error == QUEUED_MODEL_CHANGED || error == crate::jobs::CANCELLED || error.starts_with(QUEUED_UNAVAILABLE)
                    || error.starts_with(crate::jobs::ENGINE_STUCK)
                {
                    return Err(error);
                }
                identity = selection.identity(&mut KeyBatch::new(p, &project)?, b)?;
                snapshot = Err(error);
            }
        }
        // Failed capture can yield a discovery key for another installed quant.
        if let Err(error) = &snapshot {
            if model_conflict(error) {
                return Err(error.clone());
            }
        }
        if let Some(scope) = scope {
            // A take in this series makes the block ready, not the series complete.
            let requested_key = expected.map_or(identity.selected(), |series| series.key.as_str());
            if made.is_empty() && source != "retry" && !needs_synthesis(&project, b, requested_key, scope) {
                return superseded(made);
            }
        }
        let mut key = identity.into_render();
        if expected.is_some_and(|series| series.key != key) {
            return superseded(made);
        }
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        if made.is_empty() {
            last_attempt(b, count)?;
        }
        let attempt = last_attempt(b, 1)?;
        let local = !crate::engines::is_cloud(project.engine_of(b));
        if let (Some(queued), Some(scope)) = (selection, scope) {
            queued.verify_dispatch(p, &project, scope)?;
            if scope.execution_text.is_some() && snapshot.is_ok() {
                let mut required = required_components(p, &project, &[(0, b)], scope)?;
                required.retain(|component| !installed.contains(component));
                if scope.ensure_missing(p, &required, progress)? {
                    installed.extend(required);
                    crate::jobs::check_cancelled()?;
                    queued.verify_dispatch(p, &crate::speech::load(&p.workspace, pid)?, scope)?;
                    // Only the newly installed stress fingerprint may change the
                    // expected key. Re-enter admission with a fresh project and
                    // snapshot, without consuming a take or accepting manual edits.
                    if scope.late_stress.get().is_some() && batch.stress_model.get() == Some(&None) {
                        batch.stress_model.take();
                        key = batch.identity(b, None).into_render();
                    }
                    series.insert(id.to_string(), RenderSeries { block: b.clone(), key, higgs });
                    continue;
                }
            }
        }
        let generation = if local && snapshot.is_ok() { batch.render_generation(b)? } else { None };
        drop(batch);
        let entries = if local && snapshot.is_ok() { dictionary(p, &project) } else { Vec::new() };
        let generate = |selected| match &generation {
            Some(voice) => {
                SpeechPaths::check_dispatch()?;
                voice.verify(&p.voices_dir)?;
                synth_local_bound(p, pid, &project, b, attempt, &entries, None, selected, Some(voice))
            }
            None => render_local_attempt(p, pid, &project, b, attempt, &entries, selected),
        };
        let capture = crate::app::hub::device::Capture::begin(local);
        let result = with_dispatch(p, pid, scope, || match &snapshot {
            Err(error) => Err(error.clone()),
            Ok(None) if !local => {
                // OpenRouter has no submission callback after the spending check.
                // Only a mixed order needs to reserve local settings for that call.
                let openrouter = std::cell::Cell::new(None);
                cloud_request(p, pid, &project, b, attempt, None, || {
                    drop(openrouter.take());
                    crate::jobs::check_cancelled()?;
                    #[cfg(test)]
                    if let Some(change) = queued_selection_tests::BEFORE_PHRASE.take() {
                        change();
                    }
                    let fresh = crate::speech::load(&p.workspace, pid)?;
                    if let (Some(queued), Some(scope)) = (selection, scope) {
                        let current = fresh.blocks().find(|block| block.id == id).ok_or(DISCARDED)?;
                        if current.hidden || sp::says_nothing(&current.text) || !scope.includes(&fresh, current) || keep_approval(&fresh, current, scope) {
                            return Err(DISCARDED.into());
                        }
                        if fresh.engine_of(current) != project.engine_of(b) {
                            return Err(QUEUED_MODEL_CHANGED.into());
                        }
                        queued.verify_dispatch(p, &fresh, scope)?;
                    }
                    let Some((_, current)) = speech_selection(p, &fresh, &ids)?.render.pop() else {
                        return Err(DISCARDED.into());
                    };
                    if sp::active_approved(current) || !unchanged_series(current, b) || block_identity(p, &fresh, current)?.into_render() != key
                        || scope.is_some_and(|s| !s.includes(&fresh, current))
                    {
                        return Err(DISCARDED.into());
                    }
                    if let (Some(selection), Some(scope)) = (selection, scope) {
                        selection.verify_dispatch(p, &fresh, scope)?;
                        if project.engine_of(b) == "openrouter" {
                            let active = selection.execution_blocks(&fresh, scope)?;
                            let required = selection.required_choices(&fresh, &active)?;
                            openrouter.set(RenderChoice::lock_verified(p, &required)?);
                        }
                    }
                    Ok(())
                })
            }
            Ok(selected) => match selection.map(|s| s.choice(&project, b)).transpose()? {
                Some(choice) if choice.backend.is_some() && choice.tag.is_none() && choice.custom_higgs.is_none() => {
                    choice.with_fixed_backend(p, || generate(selected.as_ref()))
                }
                _ => generate(selected.as_ref()),
            },
        });
        let measured = capture.finish();
        let result = result.map_err(|e| {
            if selection.is_some() && project.engine_of(b) == "higgs" && e.contains(".gguf")
                && (e.contains(&p.models_root.display().to_string())
                    || e.contains(&crate::engines::acpp::higgs_gguf(&p.models_root).display().to_string()))
                && !e.starts_with(crate::jobs::ENGINE_STUCK)
            {
                t!("render-higgs-model-missing", path = "Higgs GGUF")
            } else if selection.is_some() || crate::engines::is_cloud(project.engine_of(b)) {
                checked_diagnostic(p, project.engine_of(b), e)
            } else {
                e
            }
        });
        let speed = result.as_ref().ok().map(|(_, _, take)| (take.duration, take.synth_secs));
        let stalled = result.as_ref().err().filter(|e| e.starts_with(crate::jobs::ENGINE_STUCK)).cloned();
        if let Err(e) = &result {
            if e == DISCARDED {
                return superseded(made);
            }
            if stalled.is_none() && selection.is_some() && (e == QUEUED_MODEL_CHANGED || model_conflict(e)) {
                return Err(QUEUED_MODEL_CHANGED.to_string());
            }
            if e == crate::jobs::CANCELLED || e.starts_with(QUEUED_UNAVAILABLE) || model_conflict(e) {
                return Err(e.clone());
            }
        }
        let mut output = None;
        // Keep the final settings check atomic with the numbered file and project
        // publication, but never hold the settings mutex while running FFmpeg.
        let mut publication = None;
        let mut voice_publication = None;
        let kept = crate::speech::storage::try_edit(&p.workspace, pid, |fresh| {
            crate::jobs::check_cancelled()?;
            let current = fresh.blocks().find(|block| block.id == id).ok_or(DISCARDED)?;
            if current.hidden || scope.is_some_and(|s| !s.includes(fresh, current)) {
                return Err(DISCARDED.into());
            }
            if let (Some(selection), Some(scope)) = (selection, scope) {
                selection.check_engine(fresh, current, scope)?;
                if keep_approval(fresh, current, scope) || sp::silent_for(fresh, current) {
                    return Err(DISCARDED.into());
                }
                if result.is_ok() && !crate::engines::is_cloud(project.engine_of(b)) && fresh.voice_of(current) != project.voice_of(b) {
                    selection.verify(p, fresh, &[(0, current)])?;
                    return Err(DISCARDED.into());
                }
                match &result {
                    Err(e) => selection.verify(p, fresh, &[(0, current)]).map_err(|conflict| {
                        if e.starts_with(crate::jobs::ENGINE_STUCK) { e.clone() } else { conflict }
                    })?,
                    Ok(_) if matches!(snapshot, Ok(None)) => selection.verify(p, fresh, &[(0, current)])?,
                    Ok(_) => selection.check_attempt(p, fresh, current, &snapshot)?,
                }
            }
            if let (Ok(Some(selected)), Ok(rendered)) = (&snapshot, &result) {
                if fresh.voice_of(current) != project.voice_of(b) {
                    return Err(t!("render-model-changed"));
                }
                if let Err(e) = selected.verify(fresh.engine_of(current), render_preset(fresh, current), &rendered.2.engine) {
                    return Err(if selection.is_some() && e != crate::jobs::CANCELLED { QUEUED_MODEL_CHANGED.to_string() } else { e });
                }
            }
            // A recording may consume the attempt number while synthesis runs. Only append
            // beside it; neither selection nor the next attempt belongs to us any more.
            let imported = result.is_ok() && current.takes.len() > b.takes.len()
                && current.takes.starts_with(&b.takes)
                && current.takes[b.takes.len()..].iter().all(|take| take.source == "own")
                && current.text == b.text && current.review == b.review
                && sp::approved_number(current) == sp::approved_number(b)
                && current.approved_take_inferred == b.approved_take_inferred;
            let current_key = match selection {
                Some(selection) => {
                    let candidate = selection.identity(&mut KeyBatch::prepared(p, fresh, observed)?, current)?.into_render();
                    #[cfg(test)]
                    if let Some(change) = queued_selection_tests::BEFORE_COMMIT.take() {
                        change();
                    }
                    selection.verify(p, fresh, &[(0, current)]).map_err(|error| match &result {
                        Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) => e.clone(),
                        _ => error,
                    })?;
                    candidate
                }
                None => prepared_identity(p, fresh, current, observed)?.into_render(),
            };
            if (!imported && (!unchanged_series(current, b) || current.takes != b.takes))
                || (crate::app::project_revision_at(&dir)? != revision && *fresh == project)
                || speech_selection(p, fresh, &ids)?.render.is_empty()
                || current_key != key
            {
                if let Err(e) = &result {
                    if e.starts_with(crate::jobs::ENGINE_STUCK) {
                        return Err(e.clone());
                    }
                }
                return Err(DISCARDED.into());
            }
            let required = match (selection, scope) {
                (Some(queued), Some(scope)) => {
                    let blocks = queued.execution_blocks(fresh, scope)?;
                    queued.required_choices(fresh, &blocks)?
                }
                _ => Vec::new(),
            };
            let changed = || required.iter().any(|choice| {
                RenderChoice::read(p, &choice.engine, choice.base_talker).as_ref() != Ok(*choice)
            });
            let guard_publication = || RenderChoice::lock_verified(p, &required);
            let block = fresh.block_mut(id).ok_or(DISCARDED)?;
            let select = !imported && auto_select(block);
            let outcome = match result {
                Ok((samples, ignored, mut take)) => {
                    let n = last_attempt(block, 1)?;
                    let file = format!("{}-{n}.flac", b.id);
                    let path = takes_dir(p, pid).join(&file);
                    if path.try_exists().map_err(|e| e.to_string())? {
                        return Err(format!("{file}: take already exists"));
                    }
                    check_higgs()?;
                    let dir = takes_dir(p, pid);
                    // The WAV must be guarded even on a partial write, but FFmpeg
                    // must not keep the global settings mutex while encoding it.
                    let staging = guard_publication()?;
                    let wav = std::fs::create_dir_all(&dir)
                        .and_then(|()| tempfile::Builder::new().suffix(".wav").tempfile_in(&dir))
                        .map_err(|e| e.to_string())
                        .and_then(|file| {
                            let wav = file.into_temp_path();
                            #[cfg(test)]
                            if let Some(write) = queued_selection_tests::STAGE_WAV.take() {
                                write(&wav)?;
                            }
                            crate::audio::wavio::write_mono_f32(&wav, &samples, SR)?;
                            Ok(wav)
                        });
                    drop(staging);
                    let encoded = wav.and_then(|wav| {
                        crate::jobs::check_cancelled()?;
                        let staged = tempfile::Builder::new().suffix(".flac").tempfile_in(&dir)
                            .map_err(|e| e.to_string())?.into_temp_path();
                        crate::audio::media::encode_audio(&wav, &staged, "flac", false)?;
                        let bytes = std::fs::metadata(&staged).map_err(|e| e.to_string())?.len();
                        Ok((staged, bytes))
                    });
                    #[cfg(test)]
                    if let Some(change) = queued_selection_tests::AFTER_ENCODE.take() {
                        change();
                    }
                    crate::jobs::check_cancelled()?;
                    check_higgs()?;
                    if let Some(voice) = &generation {
                        voice_publication = Some(voice.publication(&p.voices_dir)?);
                    }
                    publication = guard_publication()?;
                    let written = encoded.and_then(|(staged, bytes)| {
                        staged.persist_noclobber(&path).map_err(|e| e.error.to_string())?;
                        output = Some(path);
                        Ok(bytes)
                    });
                    match written {
                        Ok(bytes) => {
                            crate::jobs::check_cancelled()?;
                            take.n = n;
                            take.file = file;
                            take.bytes = bytes;
                            take.key = key.clone();
                            take.source = source.into();
                            block.takes.push(take);
                            if select {
                                block.active = Some(n);
                                block.error = None;
                                if block.review == "approved" && block.approved_take.is_none() {
                                    clear_review(block);
                                }
                            }
                            Ok((n, ignored, (!imported).then(|| block.clone())))
                        }
                        Err(e) => {
                            let e = checked_diagnostic(p, project.engine_of(b), e);
                            if !select {
                                return Err(e);
                            }
                            block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                            Err(e)
                        }
                    }
                }
                Err(e) => {
                    if !select {
                        return Err(e);
                    }
                    publication = guard_publication()?;
                    block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                    Err(e)
                }
            };
            if !required.is_empty() {
                #[cfg(test)]
                if let Some(change) = queued_selection_tests::BEFORE_SAVE.take() {
                    change();
                }
                if changed() {
                    if let Err(e) = &outcome {
                        if e.starts_with(crate::jobs::ENGINE_STUCK) {
                            return Err(e.clone());
                        }
                    }
                    return Err(QUEUED_MODEL_CHANGED.into());
                }
            }
            Ok(outcome)
        });
        drop(publication);
        if let Some(error) = stalled {
            return Err(error);
        }
        if !matches!(kept, Ok(Ok(_))) {
            if let Some(path) = output {
                if let Err(e) = std::fs::remove_file(&path) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        if kept.as_ref().is_err_and(|error| error == QUEUED_MODEL_CHANGED) {
                            tracing::error!("could not remove unpublished audio for {id}: {e}");
                            return Err(QUEUED_MODEL_CHANGED.into());
                        }
                        return Err(format!("{id}: {e}"));
                    }
                }
            }
        }
        match kept {
            Err(e) if e == DISCARDED => return superseded(made),
            Ok(Ok((n, ignored, next))) => {
                if let (Some(measured), Some((media, work))) = (measured, speed) {
                    measured.accept(media, work);
                }
                made.push(n);
                progress(json!({ "type": "progress", "stage": "speech_block_done", "block": id, "ignored": ignored }));
                let Some(block) = next else { return Ok(made) };
                series.insert(id.to_string(), RenderSeries { block, key, higgs });
            }
            Err(e) | Ok(Err(e)) => return Err(checked_diagnostic(p, project.engine_of(b), e)),
        }
    }
    Ok(made)
}

#[cfg(test)]
impl SpeechPaths {
    pub(crate) fn assert_prepared_higgs_conflict(&self, directory: &Path) {
        use std::fs;
        let mut project = sp::from_lines("Book", "Hello.", "Narrator");
        project.settings.engine = "higgs".into();
        project.settings.auto_stress = false;
        let pid = sp::new_id();
        crate::speech::save(&self.workspace, &pid, &project).unwrap();
        let project = crate::speech::load(&self.workspace, &pid).unwrap();
        let scope = Scope::default();
        let ids = wanted(&project, &scope);
        for name in ["voice.GgUf", "chat_template.jinja"] {
            let candidates = synthesis_candidates(self, &project, &ids, &scope).unwrap();
            let higgs = candidates.iter().find_map(|(_, b)| plan_higgs(self, &project, b));
            let selected = higgs.as_ref().unwrap().as_ref().unwrap();
            let (_, b) = retain_needed(self, &project, candidates, &scope, Some(selected)).unwrap()[0];
            verify_higgs(Some(selected), &project, b).unwrap();
            let key = block_identity(self, &project, b).unwrap().into_render();
            let mut series = BTreeMap::from([(b.id.clone(), RenderSeries { block: b.clone(), key: key.clone(), higgs })]);
            let path = directory.join(name);
            let mut bytes = fs::read(&path).unwrap();
            let stamp = path.metadata().unwrap().modified().unwrap();
            for value in [b'b', b'a'] {
                *bytes.last_mut().unwrap() = value;
                fs::write(&path, &bytes).unwrap();
                fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
                assert_eq!(block_key(self, &project, b).unwrap() == key, value == b'a');
                render_snapshot_tests::RENDER.set(Some(Box::new(|_, _| panic!("stale render"))));
                let result = render_series(self, &pid, &b.id, 1, "synth", &|_| {}, Some(&scope), &mut series);
                assert!(render_snapshot_tests::RENDER.take().is_some());
                assert_eq!(result.unwrap_err(), t!("render-model-changed"), "{name}");
            }
        }
        assert!(!takes_dir(self, &pid).exists());
    }
}

#[cfg(test)]
mod manual_choice_tests {
    use super::*;
    use std::{cell::Cell, fs, rc::Rc};

    pub(super) fn fixture(root: &Path) -> (SpeechPaths, String, Scope) {
        let p = SpeechPaths {
            repo_root: root.into(), models_root: root.join("models"),
            voices_dir: root.join("voices"), workspace: root.join("workspace"),
        };
        fs::create_dir_all(p.models_root.join("higgs-q8_0")).unwrap();
        fs::write(p.models_root.join("higgs-q8_0/q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.qc.heuristics.clear();
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        b.id = "line".into();
        b.active = Some(1);
        for n in [1, 2] {
            b.takes.push(Take { n, file: format!("original-{n}.flac"), key: key.clone(), text: b.text.clone(), ..Default::default() });
        }
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        (p, pid, Scope { ids: Some(vec!["line".into()]), force: true, ..Default::default() })
    }

    pub(super) fn mock_render(calls: &Rc<Cell<u32>>, during: impl FnOnce() + 'static) {
        let calls = calls.clone();
        render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, n| {
            calls.set(calls.get() + 1);
            during();
            Ok((vec![0.2; 4800], Value::Null, Take {
                engine: snapshot.tag(), n, text: "Hello.".into(), duration: 0.2, ..Default::default()
            }))
        })));
    }

    #[test]
    fn capture_conflict_precedes_a_fallback_key_but_not_manual_edits() {
        let _language = crate::i18n::test_language("en");
        for prepopulated in [false, true] {
            for edit in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (p, pid, mut scope) = fixture(root.path());
                let settings = p.models_root.join("active.json");
                fs::create_dir_all(p.models_root.join("higgs-q6_k")).unwrap();
                fs::write(p.models_root.join("higgs-q6_k/q6_k.gguf"), b"marker").unwrap();
                fs::write(&settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
                if prepopulated {
                    scope.force = false;
                } else {
                    crate::speech::edit(&p.workspace, &pid, |project| {
                        let b = project.block_mut("line").unwrap();
                        b.review = "approved".into();
                        b.approved_take = b.active;
                    }).unwrap();
                }
                let before = crate::speech::load(&p.workspace, &pid).unwrap();
                let b = &before.chapters[0].blocks[0];
                let key = block_key(&p, &before, b).unwrap();
                assert!(needs_synthesis(&before, b, &key, &scope));
                let mut series = BTreeMap::new();
                let invalidate = || {
                    fs::write(&settings, "{").unwrap();
                    if edit {
                        crate::speech::edit(&p.workspace, &pid, |project| {
                            project.block_mut("line").unwrap().direction = "quiet".into();
                        }).unwrap();
                    }
                };
                if prepopulated {
                    series.insert(b.id.clone(), RenderSeries { block: b.clone(), key: key.clone(), higgs: None });
                    invalidate();
                } else {
                    render_snapshot_tests::RENDER.set(Some(Box::new(|snapshot, n| {
                        assert_eq!(snapshot.tag(), "higgs:q6_k");
                        Ok((vec![0.2; 4800], Value::Null, Take { engine: snapshot.tag(), n, ..Default::default() }))
                    })));
                }
                let done = Cell::new(0);
                let progress = |event: Value| {
                    assert_eq!(event["stage"], "speech_block_done");
                    assert!(!prepopulated && done.replace(1) == 0);
                    invalidate();
                };
                let result = render_series(&p, &pid, "line", 2, "multitake", &progress, Some(&scope), &mut series);
                let after = crate::speech::load(&p.workspace, &pid).unwrap();
                let current = &after.chapters[0].blocks[0];
                let (fallback, capture) = attempt_key(&p, &after, current).unwrap();
                assert_ne!(fallback, key);
                let conflict = capture.err().expect("invalid selection");
                assert_eq!(conflict, t!("render-model-changed"));
                if edit {
                    assert_eq!(result.unwrap(), if prepopulated { vec![] } else { vec![3u32] });
                    assert_eq!(current.direction, "quiet");
                } else {
                    assert_eq!(result.unwrap_err(), conflict);
                }
                assert_eq!(done.get(), usize::from(!prepopulated));
                assert_eq!((current.active, current.approved_take), (b.active, b.approved_take));
                assert!(current.error.is_none() && current.takes.starts_with(&b.takes));
                assert_eq!(current.takes.len(), b.takes.len() + done.get());
                let dir = takes_dir(&p, &pid);
                if prepopulated {
                    assert!(!dir.exists());
                } else {
                    assert_eq!(current.takes[2].key, key);
                    assert_eq!(current.takes[2].engine, "higgs:q6_k");
                    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
                    assert!(fs::read(dir.join("line-3.flac")).unwrap().starts_with(b"fLaC"));
                }
            }
        }
    }

    #[test]
    fn model_conflict_survives_a_changed_key_and_preserves_approval() {
        let _language = crate::i18n::test_language("ru");
        let original = t!("render-model-changed");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            let b = project.block_mut("line").unwrap();
            b.review = "approved".into();
            b.approved_take = b.active;
        }).unwrap();
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        let key = block_key(&p, &before, &before.chapters[0].blocks[0]).unwrap();
        let settings = p.models_root.join("active.json");
        fs::create_dir_all(p.models_root.join("higgs-q6_k")).unwrap();
        fs::write(p.models_root.join("higgs-q6_k/q6_k.gguf"), b"marker").unwrap();
        render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, _| {
            assert_eq!(snapshot.tag(), "higgs:q8_0");
            fs::write(settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
            let conflict = t!("render-model-changed");
            // Concurrent renders must not refresh the Russian entry during eviction.
            crate::i18n::set_language("fr").unwrap();
            let diagnostics: std::collections::HashSet<_> = (0..513)
                .map(|n| t!("render-higgs-model-missing", path = format!("model-{n}.gguf")))
                .collect();
            assert_eq!(diagnostics.len(), 513);
            crate::i18n::set_language("en").unwrap();
            assert_ne!(conflict, t!("render-model-changed"));
            assert_eq!(crate::i18n::in_english(&conflict), conflict);
            Err(conflict)
        })));
        let result = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!("not committed"), Some(&scope));
        assert_eq!(result.unwrap_err(), original);
        let after = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_ne!(key, block_key(&p, &after, &after.chapters[0].blocks[0]).unwrap());
        assert!(before == after);
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn manual_choice_during_render_stops_the_series() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let calls = Rc::new(Cell::new(0));
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        mock_render(&calls, move || {
            crate::speech::edit(&workspace, &project_id, |project| project.block_mut("line").unwrap().active = Some(2)).unwrap();
        });
        let made = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope)).unwrap();
        assert_eq!(calls.get(), 1);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!(b.active, Some(2));
        assert!(made.is_empty() && b.error.is_none() && !takes_dir(&p, &pid).exists());
    }

    #[test]
    fn qc_scores_only_the_checked_recording_after_manual_selection() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let made = BTreeMap::from([("line".into(), vec![1])]);
        let calls = Cell::new(0);
        let failed = check_takes(&p, &pid, &made, false, &|event| {
            assert_eq!(event["stage"], "speech_qc");
            calls.set(calls.get() + 1);
            crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().active = Some(2)).unwrap();
        }).unwrap();
        assert_eq!(calls.get(), 1);
        assert!(failed.is_empty());
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, b.review.as_str()), (Some(2), ""));
        assert!(b.takes[0].qc.is_some() && b.takes[1].qc.is_none());
        let key = block_key(&p, &project, b).unwrap();
        let input = CheckInput::prepare(&b.takes[1], "unused".into(), false, decode_for_check).unwrap();
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.block_mut("line").unwrap().takes[1].file = "replacement.flac".into();
        }).unwrap();
        let checks = [(2, crate::audio::qc::Check::default())];
        assert!(save_checks(&p, &pid, b, &key, &[input], &checks, || Ok(())).unwrap_err().contains("take 2 changed"));
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        assert!(stored.chapters[0].blocks[0].takes[1].qc.is_none());
    }

    #[test]
    fn force_respects_the_approved_number_and_does_not_transfer_it() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, direct) = fixture(root.path());
        let bulk = Scope { force: true, ..Default::default() };
        let calls = Rc::new(Cell::new(0));
        crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().review = "approved".into()).unwrap();
        mock_render(&calls, || {});
        let run = |scope| voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(scope)).unwrap();
        assert!(run(&bulk).is_empty());
        assert_eq!(calls.get(), 0);
        assert_eq!(run(&direct), [3]);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, b.approved_take, b.approved_take_inferred), (Some(1), Some(1), true));
        assert_eq!(b.takes[2].key, block_key(&p, &project, b).unwrap());
        crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().active = Some(2)).unwrap();
        mock_render(&calls, || {});
        assert_eq!(run(&bulk), [4]);
        assert_eq!(calls.get(), 2);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, sp::approved_number(b), b.review.as_str()), (Some(4), Some(1), "approved"));
        assert!(!sp::active_approved(b));
    }

    #[test]
    fn own_selection_continues_but_new_protection_stops_attempts_and_retry() {
        for change in ["none", "approved", "pin", "unpin", "fix", "active", "key"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, direct) = fixture(root.path());
            if change == "unpin" {
                crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().pinned = Some(1)).unwrap();
            }
            let calls = Rc::new(Cell::new(0));
            let mut series = BTreeMap::new();
            mock_render(&calls, || {});
            let progress = |_: Value| {
                mock_render(&calls, || {});
                if calls.get() != 1 || change == "none" {
                    return;
                }
                crate::speech::edit(&p.workspace, &pid, |project| {
                    let b = project.block_mut("line").unwrap();
                    match change {
                        "approved" => {
                            b.review = "approved".into();
                            b.approved_take = b.active;
                        }
                        "pin" => b.pinned = b.active,
                        "unpin" => b.pinned = None,
                        "fix" => b.review = "fix".into(),
                        "active" => b.active = Some(2),
                        "key" => b.direction = "quiet".into(),
                        _ => unreachable!(),
                    }
                }).unwrap();
            };
            let made = render_series(&p, &pid, "line", 2, "multitake", &progress, Some(&direct), &mut series).unwrap();
            let retry = render_series(&p, &pid, "line", 1, "retry", &progress, Some(&direct), &mut series).unwrap();
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let b = &project.chapters[0].blocks[0];
            if change == "none" {
                assert_eq!((made, retry, calls.get(), b.active), (vec![3, 4], vec![5], 3, Some(5)));
                assert_eq!(b.takes[4].key, block_key(&p, &project, b).unwrap());
            } else {
                assert_eq!((made, retry, calls.get()), (vec![3], vec![], 1), "{change}");
                let selected = match change { "unpin" => 1, "active" => 2, _ => 3 };
                assert_eq!(b.active, Some(selected));
                assert_eq!(b.review, if matches!(change, "approved" | "fix") { change } else { "" });
                assert_eq!(b.pinned, (change == "pin").then_some(3));
                assert_eq!(sp::approved_number(b), (change == "approved").then_some(3));
            }
            assert!(render_snapshot_tests::RENDER.take().is_some());
        }
    }

    #[test]
    fn qc_rank_advances_the_series_only_while_it_owns_the_selection() {
        for change in ["none", "pin", "unpin", "approved", "fix"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            if change == "unpin" {
                crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().pinned = Some(1)).unwrap();
            }
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let b = &project.chapters[0].blocks[0];
            let key = block_key(&p, &project, b).unwrap();
            let mut expected = RenderSeries { block: b.clone(), key: key.clone(), higgs: None };
            let inputs: Vec<_> = b.takes.iter().map(|take| {
                CheckInput::prepare(take, "unused".into(), false, decode_for_check).unwrap()
            }).collect();
            let checks = [1, 2].map(|n| (n, crate::audio::qc::Check {
                passed: false, wer: if n == 1 { 0.7 } else { 0.2 }, ..Default::default()
            }));
            if change != "none" {
                crate::speech::edit(&p.workspace, &pid, |project| {
                    let b = project.block_mut("line").unwrap();
                    match change {
                        "pin" => b.pinned = b.active,
                        "unpin" => b.pinned = None,
                        _ => b.review = change.into(),
                    }
                }).unwrap();
            }
            let retry = publish_checks(&p, &pid, b, &key, &inputs, &checks, || Ok(()), Some(&mut expected), true, None).unwrap();
            let stored = crate::speech::load(&p.workspace, &pid).unwrap();
            let block = &stored.chapters[0].blocks[0];
            assert_eq!(retry, change == "none");
            assert_eq!(block.active, Some(if retry { 2 } else { 1 }));
            assert_eq!(expected.current(block, &key), retry);
            assert!(block.takes.iter().all(|take| take.qc.is_some()));
        }
    }

    #[test]
    fn concurrent_import_owns_its_number_and_selection() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let calls = Rc::new(Cell::new(0));
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        let original = dir.join("line-3.flac");
        mock_render(&calls, move || {
            crate::speech::edit(&workspace, &project_id, |project| {
                let b = project.block_mut("line").unwrap();
                fs::write(original, b"recording").unwrap();
                b.takes.push(Take { n: 3, file: "line-3.flac".into(), source: "own".into(), ..b.takes[0].clone() });
                b.active = Some(3);
            }).unwrap();
        });
        let made = voice_block_in_scope(&p, &pid, "line", 2, "multitake", &|_| {}, Some(&scope)).unwrap();
        assert_eq!((made, calls.get()), (vec![4], 1));
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!((b.active, b.takes[3].n, b.takes[3].file.as_str()), (Some(3), 4, "line-4.flac"));
        assert_eq!(b.takes[3].key, block_key(&p, &project, b).unwrap());
        assert_eq!(fs::read(dir.join("line-3.flac")).unwrap(), b"recording");
        assert!(fs::read(dir.join("line-4.flac")).unwrap().starts_with(b"fLaC"));
    }

    #[test]
    fn deleted_edited_reverted_cancelled_or_superseded_attempt_publishes_nothing() {
        for change in ["delete", "edit", "revert", "cancel", "error"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            let workspace = p.workspace.clone();
            let project_id = pid.clone();
            let calls = Rc::new(Cell::new(0));
            let counter = calls.clone();
            render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, n| {
                counter.set(counter.get() + 1);
                if change == "cancel" {
                    return Err(crate::jobs::CANCELLED.into());
                }
                crate::speech::edit(&workspace, &project_id, |project| {
                    match change {
                        "delete" => project.chapters[0].blocks.clear(),
                        "error" => project.block_mut("line").unwrap().active = Some(2),
                        _ => project.block_mut("line").unwrap().text = "Different.".into(),
                    }
                }).unwrap();
                if change == "revert" {
                    crate::speech::edit(&workspace, &project_id, |project| project.block_mut("line").unwrap().text = "Hello.".into()).unwrap();
                }
                if change == "error" {
                    return Err("old error".into());
                }
                Ok((vec![0.1; 4800], Value::Null, Take { n, engine: snapshot.tag(), ..Default::default() }))
            })));
            let result = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!("not committed"), Some(&scope));
            if change == "cancel" {
                assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
            } else {
                assert!(result.unwrap().is_empty());
            }
            assert_eq!(calls.get(), 1);
            assert!(!takes_dir(&p, &pid).exists());
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(project.blocks().count(), usize::from(change != "delete"));
            for b in project.blocks() {
                assert_eq!(b.active, Some(if change == "error" { 2 } else { 1 }));
                assert!(b.error.is_none() && b.takes.len() == 2);
            }
        }
    }

    #[test]
    fn google_rechecks_approval_even_for_addressed_force_before_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.engine = "google".into();
            project.settings.cloud_voice = "test".into();
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let before = &project.chapters[0].blocks[0];
        let key = block_key(&p, &project, before).unwrap();
        let keys = BTreeMap::from([(before.id.clone(), key)]);
        let calls = Cell::new(0);
        let run = |b: &Block, scope: &Scope| {
            let wants = [3, 4].map(|n| (b, crate::app::google::Want { n, text: b.text.clone(), style: String::new() }));
            dispatch_prefetch(&p, &pid, scope, &keys, wants.into(), |requests| {
                calls.set(calls.get() + 1);
                assert_eq!(requests.iter().map(|w| w.n).collect::<Vec<_>>(), [3, 4]);
                Ok(())
            }).unwrap();
        };
        run(before, &scope);
        assert_eq!(calls.replace(0), 1);
        crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().review = "approved".into()).unwrap();
        run(before, &scope);
        let approved = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &approved.chapters[0].blocks[0];
        run(b, &Scope { force: true, ..Default::default() });
        assert_eq!(calls.get(), 0);
        run(b, &scope);
        assert_eq!(calls.get(), 0);
        assert!(voice_block_in_scope(&p, &pid, "line", 2, "synth", &|_| panic!(), Some(&scope)).unwrap().is_empty());
        assert!(synth_block_cloud(&p, &pid, &approved, b, 3, None).is_err());
    }
}

#[cfg(test)]
mod queued_selection_tests {
    use super::*;
    use super::manual_choice_tests::{fixture, mock_render};
    use std::{cell::Cell, fs, rc::Rc};

    fn checked_selection(
        p: &SpeechPaths, project: &SpeechProject, ids: &[String], scope: &Scope,
    ) -> Result<std::sync::Arc<QueuedSelection>, (&'static str, String)> {
        checked_order(p, project, ids, scope).map(|(selection, _)| selection)
    }

    fn synth(p: &SpeechPaths, pid: &str, scope: &Scope, progress: &dyn Fn(Value)) -> Result<Value, String> {
        super::synth(p, pid, scope.clone(), scope.submitted.clone(), progress)
    }

    fn try_queue(pid: &str, scope: &Scope) -> Option<u64> {
        super::try_queue(pid, scope, &scope.submitted)
    }

    thread_local! {
        pub(super) static PREPARE: Cell<Option<Box<dyn FnOnce() -> Result<(), String>>>> = const { Cell::new(None) };
        pub(super) static INSTALL: Cell<Option<Box<dyn FnOnce(&[&str]) -> Result<(), String>>>> = const { Cell::new(None) };
        pub(super) static BEFORE_COMMIT: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
        pub(super) static BEFORE_NEXT: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
        pub(super) static BEFORE_PHRASE: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
        pub(super) static STAGE_WAV: Cell<Option<fn(&Path) -> Result<(), String>>> = const { Cell::new(None) };
        pub(super) static AFTER_ENCODE: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
        pub(super) static BEFORE_SAVE: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
        pub(super) static AFTER_READINESS: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
        pub(super) static AFTER_ORDER: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    }

    #[test]
    fn backend_switch_inside_fixed_load_is_not_hidden_by_restoring_the_setting() {
        use crate::engines::{audio8, models, supertonic};
        let root = tempfile::tempdir().unwrap();
        let (p, _, _) = fixture(root.path());
        let gguf = audio8::gguf(&p.models_root);
        fs::create_dir_all(gguf.parent().unwrap()).unwrap();
        fs::write(gguf, b"marker").unwrap();
        for engine in [audio8::ENGINE, supertonic::ENGINE] {
            let choice = RenderChoice::read(&p, engine, false).unwrap();
            let result = choice.with_fixed_backend(&p, || {
                models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
                let loaded = if engine == audio8::ENGINE {
                    audio8::Model::load(&p.repo_root, &p.models_root).map(drop)
                } else {
                    supertonic::Model::load(&p.repo_root, &p.models_root).map(drop)
                };
                models::set_selection(&p.models_root, "tts_backend", "cpu").unwrap();
                loaded
            });
            assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
            assert!(FIXED_BACKEND.get().is_none());
        }
    }

    #[test]
    fn changed_backend_inside_qc_transaction_cannot_rank_or_score() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &before.chapters[0].blocks[0];
        let key = block_key(&p, &before, b).unwrap();
        let mut series = RenderSeries { block: b.clone(), key: key.clone(), higgs: None };
        let inputs: Vec<_> = b.takes.iter().map(|take| {
            CheckInput::prepare(take, "unused".into(), false, decode_for_check).unwrap()
        }).collect();
        let checks = [1, 2].map(|n| (n, crate::audio::qc::Check {
            passed: false, wer: if n == 1 { 0.8 } else { 0.1 }, ..Default::default()
        }));
        let error = publish_checks(&p, &pid, b, &key, &inputs, &checks, || {
            crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
            Ok(())
        }, Some(&mut series), true, Some(&scope)).unwrap_err();
        assert_eq!(error, QUEUED_MODEL_CHANGED);
        assert_eq!(series.block, *b);
        assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap(), before);
    }

    #[test]
    fn provider_submit_and_google_worker_share_only_the_current_order() {
        use crate::engines::models::set_selection;
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let dir = p.workspace.join(&pid);
        let handle = dir.join("remote.json");
        let run = crate::app::remote::Run {
            repo_root: &p.repo_root, models_root: &p.models_root, project: &pid,
            task: vs_providers::Task::Speech, handle_file: &handle,
        };
        for provider in [vs_providers::Provider::Fal, vs_providers::Provider::Runware] {
            let failure = with_dispatch(&p, &pid, Some(&scope), || {
                set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
                assert_eq!(run.expect_no_submission(provider), QUEUED_MODEL_CHANGED);
                set_selection(&p.models_root, "tts_backend", "cpu").unwrap();
                Ok(())
            });
            assert_eq!(failure.unwrap_err(), QUEUED_MODEL_CHANGED);
            assert!(!handle.exists());
        }
        let wav = dir.join("cloud/google/test.wav");
        let error = send_checked_batch(&p, &pid, &scope, || {
            let result = crate::app::google::Want::cache_in_worker(&dir, || {
                set_selection(&p.models_root, "tts", "q6_k").unwrap();
            });
            set_selection(&p.models_root, "tts", "q8_0").unwrap();
            assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
            SpeechPaths::check_dispatch()
        }).unwrap_err();
        assert_eq!(error, QUEUED_MODEL_CHANGED);
        assert!(!wav.exists());
        send_checked_batch(&p, &pid, &scope, || crate::app::google::Want::cache_in_worker(&dir, || {})).unwrap();
        assert!(wav.is_file());
    }

    #[test]
    fn stale_order_never_populates_library_own_or_continuation_wavs() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let refs = p.workspace.join(&pid).join("refs");
        let takes = takes_dir(&p, &pid);
        for dir in [&refs, &takes, &p.voices_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        let voice = p.voices_dir.join("Reader.wav");
        crate::audio::wavio::write_mono_f32(&voice, &vec![0.1; SR as usize * 2], SR).unwrap();
        fs::copy(&voice, refs.join("own.wav")).unwrap();
        let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
        book.settings.voice = Some("Reader".into());
        book.settings.continuation = true;
        book.chapters[0].blocks.push(Block {
            id: "next".into(), text: "Next.".into(), ..Default::default()
        });
        let line = book.block_mut("line").unwrap();
        line.own_ref = Some(sp::OwnRef { file: "own.wav".into(), text: String::new(), whole: false });
        line.takes[0].duration = 1.0;
        crate::engines::models::set_selection(&p.models_root, "higgs_ref_secs", "1").unwrap();
        crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
        let result = with_dispatch(&p, &pid, Some(&scope), || {
            crate::voices::prepare_reference(&p.voices_dir, "Reader", 1.0, 1)
        });
        assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
        for b in book.blocks() {
            let result = with_dispatch(&p, &pid, Some(&scope), || render_local_attempt(&p, &pid, &book, b, 3, &[], None));
            assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED, "{}", b.id);
        }
        assert_eq!(fs::read_dir(p.voices_dir.join(".work/refs")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(takes).unwrap().count(), 0);
        assert_eq!(fs::read_dir(refs).unwrap().count(), 1);
    }

    #[test]
    fn reference_conflict_during_encoding_discards_staging_and_transcript() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let dir = root.path().join("refs");
        fs::create_dir(&dir).unwrap();
        let wav = dir.join("cache.wav");
        let result = with_dispatch(&p, &pid, Some(&scope), || {
            SpeechPaths::cache_reference(&wav, |staged| {
                crate::audio::wavio::write_mono_f32(staged, &[0.1; 2400], SR)?;
                crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
                Ok(())
            }, || panic!("stale transcript"))
        });
        assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn equal_tags_do_not_authorize_a_different_queued_model_snapshot() {
        let _language = crate::i18n::test_language("en");
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(first.path());
        let (other, _, _) = fixture(second.path());
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        let mut queued = QueuedSelection::capture(&p, &project, &[(0, b)]).unwrap();
        queued.snapshots = QueuedSelection::capture(&other, &project, &[(0, b)]).unwrap().snapshots;
        queued.verify(&p, &project, &[(0, b)]).unwrap();
        let (_, attempt) = attempt_key(&p, &project, b).unwrap();
        let actual = attempt.as_ref().unwrap().as_ref().unwrap();
        actual.verify("higgs", None, "higgs:q8_0").unwrap();
        assert_eq!(queued.captured_higgs().unwrap().tag(), actual.tag());
        assert_eq!(queued.check_attempt(&p, &project, b, &attempt).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    fn assert_dictionary_diagnostic(error: &str, p: &SpeechPaths) {
        let dictionary = crate::text::pron_dict::global_path(&p.repo_root);
        assert!(!error.contains(&p.repo_root.display().to_string()), "{error}");
        assert!(!error.contains(&p.repo_root.to_string_lossy().replace('\\', "/")), "{error}");
        let relative = dictionary.strip_prefix(&p.repo_root).unwrap();
        assert!(error.contains(&format!("{}: EOF while parsing an object at line 1 column 1", relative.display())), "{error}");
    }

    #[test]
    fn per_block_dictionary_errors_are_relative_in_partial_and_all_failed_results() {
        let _language = crate::i18n::test_language("en");
        for partial in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            let calls = Rc::new(Cell::new(0));
            if partial {
                crate::speech::edit(&p.workspace, &pid, |book| {
                    book.chapters[0].blocks.insert(0, Block {
                        id: "first".into(), text: "Hello.".into(), ..Default::default()
                    });
                }).unwrap();
                mock_render(&calls, || {});
            }
            let scope = checked(&p, &pid, Scope { force: true, ..Default::default() });
            let dictionary = crate::text::pron_dict::global_path(&p.repo_root);
            fs::create_dir_all(dictionary.parent().unwrap()).unwrap();
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let result = synth(&p, &pid, &scope, &|event| {
                if event["stage"] == "speech_synth" && calls.get() == u32::from(partial) {
                    fs::write(&dictionary, "{").unwrap();
                }
            });
            assert_eq!(calls.get(), u32::from(partial));
            if partial {
                let report = result.unwrap();
                assert_eq!(report["done"], 1);
                assert_eq!(report["failed"].as_array().unwrap().len(), 1);
                assert_eq!(report["failed"][0]["block"], "line");
                assert_dictionary_diagnostic(report["failed"][0]["error"].as_str().unwrap(), &p);
            } else {
                assert_dictionary_diagnostic(&result.unwrap_err(), &p);
            }
        }
    }

    #[test]
    fn aggregated_conflict_and_dictionary_failure_retain_only_relative_diagnostics() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let first = checked(&p, &pid, scope.clone());
        let next = checked(&p, &pid, scope);
        let dictionary = crate::text::pron_dict::global_path(&p.repo_root);
        fs::create_dir_all(dictionary.parent().unwrap()).unwrap();
        let models = p.models_root.clone();
        let project_id = pid.clone();
        PREPARE.set(Some(Box::new(move || {
            assert_eq!(try_queue(&project_id, &next), Some(1));
            crate::engines::models::set_selection(&models, "tts_backend", "vulkan").unwrap();
            BEFORE_NEXT.set(Some(Box::new(move || {
                crate::engines::models::set_selection(&models, "tts_backend", "cpu").unwrap();
                fs::write(dictionary, "{").unwrap();
            })));
            Ok(())
        })));
        let error = synth(&p, &pid, &first, &|_| panic!()).unwrap_err();
        assert_dictionary_diagnostic(&error, &p);
        assert!(error.contains(&t!("render-model-changed")));
        assert!(!voicing(&pid));
    }

    #[test]
    fn broken_dictionary_preserves_selection_conflict_and_dispatch_does_not_recompile_it() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let dictionary = crate::text::pron_dict::global_path(&p.repo_root);
        fs::create_dir_all(dictionary.parent().unwrap()).unwrap();
        fs::write(&dictionary, "{").unwrap();
        let raw = synth_scope(&p, &pid, &scope, &|_| panic!()).unwrap_err();
        assert!(raw.contains(&dictionary.display().to_string()));
        let error = synth(&p, &pid, &scope, &|_| panic!()).unwrap_err();
        assert_dictionary_diagnostic(&error, &p);
        let queued = scope.selection.as_ref().unwrap();
        queued.verify_dispatch(&p, &project, &scope).unwrap();
        crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
        assert_eq!(synth(&p, &pid, &scope, &|_| panic!()).unwrap_err(), t!("render-model-changed"));
        assert_eq!(queued.verify_dispatch(&p, &project, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn hiding_a_reassigned_block_does_not_cancel_audible_blocks() {
        for during_render in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.chapters[0].blocks.push(Block { id: "later".into(), text: "Later.".into(), ..Default::default() });
            }).unwrap();
            let scope = checked(&p, &pid, Scope { force: true, ..Default::default() });
            let workspace = p.workspace.clone();
            let project_id = pid.clone();
            let hide = move || {
                crate::speech::edit(&workspace, &project_id, |book| {
                    let b = book.block_mut("later").unwrap();
                    b.hidden = true;
                    b.engine = Some(crate::engines::qwen_tts::ENGINE.into());
                }).unwrap();
            };
            let calls = Rc::new(Cell::new(0));
            if during_render {
                mock_render(&calls, hide);
            } else {
                hide();
                mock_render(&calls, || {});
            }
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let result = synth(&p, &pid, &scope, &|_| {}).unwrap();
            assert_eq!(result["done"], 1);
            assert_eq!(result["skipped"], 1);
            assert_eq!(calls.get(), 1);
        }
    }

    #[test]
    fn stalled_engine_precedes_movement_and_other_engine_edits() {
        for moved in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.chapters[0].blocks.push(Block { id: "later".into(), text: "Later.".into(), ..Default::default() });
            }).unwrap();
            let scope = checked(&p, &pid, Scope { from: Some("line".into()), force: true, ..Default::default() });
            let workspace = p.workspace.clone();
            let project_id = pid.clone();
            render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| {
                crate::speech::edit(&workspace, &project_id, |book| {
                    if moved {
                        book.chapters[0].blocks.swap(0, 1);
                    } else {
                        book.block_mut("line").unwrap().engine = Some(crate::engines::qwen_tts::ENGINE.into());
                    }
                }).unwrap();
                Err(crate::jobs::ENGINE_STUCK.into())
            })));
            let error = voice_block_in_scope(&p, &pid, "later", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
            assert_eq!(error, crate::jobs::ENGINE_STUCK);
            let stored = crate::speech::load(&p.workspace, &pid).unwrap();
            assert!(stored.blocks().all(|b| b.error.is_none()));
        }
    }

    #[test]
    fn reference_errors_are_redacted_before_persistence() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let paths = [
            p.voices_dir.join(".work/refs"), p.workspace.join(&pid).join("refs"),
            crate::engines::acpp::reference_cache(&p.repo_root),
        ];
        let detail = paths.iter().map(|path| format!("{}: permission denied", path.display())).collect::<Vec<_>>().join("; ");
        render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| Err(detail))));
        let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
        assert!(!error.contains(&root.path().display().to_string()));
        assert_eq!(error.matches("permission denied").count(), 3);
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(stored.chapters[0].blocks[0].error.as_ref().unwrap().text, error);
    }

    #[test]
    fn changing_the_speaker_during_a_take_does_not_stop_other_blocks() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.chapters[0].blocks.push(Block { id: "next".into(), text: "Next.".into(), ..Default::default() });
        }).unwrap();
        let scope = checked(&p, &pid, Scope { force: true, ..Default::default() });
        PREPARE.set(Some(Box::new(|| Ok(()))));
        let calls = Rc::new(Cell::new(0));
        let result = synth(&p, &pid, &scope, &|event| {
            if event["stage"] != "speech_synth" {
                return;
            }
            if calls.get() == 0 {
                let workspace = p.workspace.clone();
                let pid = pid.clone();
                mock_render(&calls, move || {
                    crate::speech::edit(&workspace, &pid, |book| {
                        book.block_mut("line").unwrap().voice = Some("Another narrator".into());
                    }).unwrap();
                });
            } else {
                mock_render(&calls, || {});
            }
        }).unwrap();
        assert_eq!(calls.get(), 2);
        assert_eq!(result["done"], 1);
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        let blocks = &stored.chapters[0].blocks;
        assert_eq!(blocks[0].takes.len(), 2);
        assert_eq!(blocks[0].voice.as_deref(), Some("Another narrator"));
        assert_eq!(blocks[1].takes.len(), 1);
    }

    #[test]
    fn a_local_conflict_precedes_a_missing_cloud_model() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.settings.engine = "fal".into();
        project.settings.cloud_model = "selected".into();
        project.block_mut("line").unwrap().engine = Some("higgs".into());
        project.chapters[0].blocks.push(Block { id: "paid".into(), text: "Next.".into(), ..Default::default() });
        let blocks = project.blocks().enumerate().collect::<Vec<_>>();
        let selection = QueuedSelection::capture(&p, &project, &blocks).unwrap();
        let scope = Scope { force: true, selection: Some(std::sync::Arc::new(selection)), ..Default::default() };
        let ids = wanted(&project, &scope);
        project.settings.cloud_model.clear();
        let cloud = synthesis_candidates(&p, &project, &ids, &scope).unwrap_err();
        assert_eq!(cloud, t!("cloud-no-model-chosen", provider = "fal"));
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(synthesis_candidates(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn missing_checkpoint_fails_only_its_block_and_the_next_request_still_runs() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.chapters[0].blocks.push(Block { id: "next".into(), text: "Next.".into(), ..Default::default() });
        }).unwrap();
        let first = checked(&p, &pid, scope);
        let next = checked(&p, &pid, Scope { ids: Some(vec!["next".into()]), ..Default::default() });
        // A freshly written GGUF is a different generation, even with identical bytes.
        let weights = p.models_root.join("higgs-q8_0");
        let offline = root.path().join("offline");
        fs::rename(&weights, &offline).unwrap();
        let project_id = pid.clone();
        PREPARE.set(Some(Box::new(move || {
            assert_eq!(try_queue(&project_id, &next), Some(1));
            PREPARE.set(Some(Box::new(move || {
                fs::rename(offline, weights).unwrap();
                Ok(())
            })));
            Ok(())
        })));
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        let error = synth(&p, &pid, &first, &|_| {}).unwrap_err();
        let missing = t!("render-higgs-model-missing", path = "Higgs GGUF");
        assert!(error.contains(&missing) && !error.contains(&root.path().display().to_string()));
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let blocks = &project.chapters[0].blocks;
        assert_eq!(blocks[0].error.as_ref().unwrap().text, missing);
        assert_eq!(blocks[0].takes.len(), 2);
        assert_eq!(blocks[1].takes.len(), 1);
        assert_eq!(calls.get(), 1);
    }

    // BEFORE_SAVE runs under selection_writes; set_selection would lock it twice.
    fn change_under_publication_lock(models: &Path, key: &str, value: &str) {
        let mut selection = crate::engines::models::try_load_selection(models).unwrap();
        selection[key] = json!(value);
        crate::engines::models::write_selection(models, &selection).unwrap();
    }

    #[test]
    fn local_publication_checks_the_other_engine_through_save() {
        use crate::engines::qwen_tts;
        for qwen_first in [false, true] {
            for change in ["render", "save", "asr"] {
                let root = tempfile::tempdir().unwrap();
                let (p, pid, _) = fixture(root.path());
                let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
                fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#).unwrap();
                crate::speech::edit(&p.workspace, &pid, |book| {
                    book.settings.lang = "en".into();
                    let qwen = Block {
                        id: "qwen".into(), text: "Hello.".into(),
                        engine: Some(qwen_tts::ENGINE.into()), voice: Some("ryan".into()), ..Default::default()
                    };
                    book.chapters[0].blocks.insert(if qwen_first { 0 } else { 1 }, qwen);
                }).unwrap();
                let scope = checked(&p, &pid, Scope { force: true, ..Default::default() });
                let calls = Rc::new(Cell::new(0));
                let first = if qwen_first { "qwen" } else { "line" };
                let last = if qwen_first { "line" } else { "qwen" };
                mock_render(&calls, || {});
                let run = |id: &str| crate::engines::with_prepared(&p.repo_root, &p.models_root, &plan, || {
                    voice_block_in_scope(&p, &pid, id, 1, "synth", &|_| {}, Some(&scope))
                });
                assert_eq!(run(first).unwrap().len(), 1);
                let before = crate::speech::load(&p.workspace, &pid).unwrap();
                let models = p.models_root.clone();
                let modify = move || {
                    let (key, value) = if change == "asr" { ("asr_backend", "cpu") }
                        else if qwen_first { ("qwen_tts_quant", "Q8_0") } else { ("tts", "q6_k") };
                    if change == "render" {
                        crate::engines::models::set_selection(&models, key, value).unwrap();
                    } else {
                        change_under_publication_lock(&models, key, value);
                    }
                };
                if change == "render" {
                    mock_render(&calls, modify);
                } else {
                    BEFORE_SAVE.set(Some(Box::new(modify)));
                    mock_render(&calls, || {});
                }
                let result = run(last);
                assert_eq!(calls.get(), 2);
                if change == "asr" {
                    assert_eq!(result.unwrap().len(), 1);
                } else {
                    assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
                    assert!(crate::speech::load(&p.workspace, &pid).unwrap() == before);
                    assert_eq!(fs::read_dir(takes_dir(&p, &pid)).unwrap().count(), 1);
                }
            }
        }
    }

    #[test]
    fn from_scope_skips_changed_engine_before_anchor_but_not_inside() {
        let _language = crate::i18n::test_language("en");
        for moved in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| {
                for id in ["move", "last"] {
                    book.chapters[0].blocks.push(Block { id: id.into(), text: "Hello.".into(), ..Default::default() });
                }
            }).unwrap();
            let scope = checked(&p, &pid, Scope { from: Some("line".into()), force: true, ..Default::default() });
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let calls = Rc::new(Cell::new(0));
            let result = synth(&p, &pid, &scope, &|event| {
                if event["stage"] == "speech_synth" {
                    mock_render(&calls, || {});
                } else if event["stage"] == "speech_block_done" && calls.get() == 1 {
                    crate::speech::edit(&p.workspace, &pid, |book| {
                        let block = book.block_mut("move").unwrap();
                        block.engine = Some(crate::engines::models::DRAMA_TTS.into());
                        block.text = "(тихо)".into();
                        if moved {
                            book.chapters[0].blocks.swap(0, 1);
                        }
                    }).unwrap();
                }
            });
            if moved {
                let result = result.unwrap();
                assert_eq!(result["done"], 2);
                assert_eq!(result["skipped"], 1);
            } else {
                assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            }
        }
    }

    #[test]
    fn local_plan_reloads_later_engines_after_preparation() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.chapters[0].blocks.push(Block { id: "later".into(), text: "Later.".into(), ..Default::default() });
        }).unwrap();
        let scope = checked(&p, &pid, Scope { force: true, ..Default::default() });
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        PREPARE.set(Some(Box::new(move || {
            crate::speech::edit(&workspace, &project_id, |book| {
                book.block_mut("later").unwrap().engine = Some(crate::engines::qwen_tts::ENGINE.into());
            }).unwrap();
            Ok(())
        })));
        assert_eq!(synth(&p, &pid, &scope, &|_| panic!("render started")).unwrap_err(), t!("render-model-changed"));
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn mixed_cloud_response_cannot_publish_after_a_local_switch() {
        for during_save in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.settings.engine = "google".into();
                book.settings.cloud_voice = "Kore".into();
                book.settings.lang = "en".into();
                book.settings.auto_stress = false;
                book.block_mut("line").unwrap().engine = Some("higgs".into());
                book.chapters[0].blocks.push(Block { id: "paid".into(), text: "Hello.".into(), ..Default::default() });
            }).unwrap();
            let before = crate::speech::load(&p.workspace, &pid).unwrap();
            let blocks: Vec<_> = before.blocks().enumerate().collect();
            let selection = QueuedSelection::capture(&p, &before, &blocks).unwrap();
            let scope = Scope { selection: Some(std::sync::Arc::new(selection)), force: true, ..Default::default() };
            let settings = p.models_root.clone();
            cloud_order_tests::PHRASE.set(Some(Box::new(move |_, _, _, _| {
                if during_save {
                    BEFORE_SAVE.set(Some(Box::new(move || change_under_publication_lock(&settings, "tts_backend", "vulkan"))));
                } else {
                    crate::engines::models::set_selection(&settings, "tts_backend", "vulkan").unwrap();
                }
                Ok((vec![0.2; 4800], None))
            })));
            let error = voice_block_in_scope(&p, &pid, "paid", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
            assert_eq!(error, QUEUED_MODEL_CHANGED);
            assert!(cloud_order_tests::PHRASE.take().is_none() && BEFORE_SAVE.take().is_none());
            assert!(crate::speech::load(&p.workspace, &pid).unwrap() == before);
            assert!(!takes_dir(&p, &pid).join("paid-1.flac").exists());
        }
    }

    #[test]
    fn audio8_model_and_server_data_diagnostics_are_relative() {
        let root = tempfile::tempdir().unwrap();
        let (p, _, _) = fixture(root.path());
        for (path, reason) in [
            (p.models_root.join("audio8/model.gguf"), "missing model"),
            (p.repo_root.join("logs/server/config.json"), "invalid port"),
        ] {
            for name in [path.display().to_string(), path.display().to_string().replace('\\', "/")] {
                let error = checked_diagnostic(&p, crate::engines::audio8::ENGINE, format!("{name}: {reason}"));
                assert!(!error.contains(&name));
                assert!(!error.contains(&root.path().display().to_string()));
                assert!(error.ends_with(reason));
            }
        }
    }

    #[test]
    fn missing_server_diagnostics_do_not_publish_executable_paths() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let path = crate::engines::acpp::exe(&p.repo_root, crate::engines::acpp::build_for("cpu").unwrap());
        let diagnostic = t!("acpp-no-server", path = path.display().to_string());
        for engine in ["higgs", crate::engines::supertonic::ENGINE, crate::engines::audio8::ENGINE] {
            let safe = checked_diagnostic(&p, engine, diagnostic.clone());
            assert!(!safe.contains(&path.display().to_string()));
            assert!(safe.contains("audiocpp_server"));
        }
        render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| Err(diagnostic))));
        let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
        assert!(!error.contains(&path.display().to_string()));
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(stored.chapters[0].blocks[0].error.as_ref().unwrap().text, error);
    }

    #[test]
    fn cloud_reassignment_before_phrase_is_a_conflict_not_a_skip() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |book| {
            book.settings.engine = "google".into();
            book.settings.lang = "en".into();
            book.settings.auto_stress = false;
            book.settings.cloud_voice = "Kore".into();
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        scope.selection = Some(std::sync::Arc::new(QueuedSelection::capture(&p, &project, &[(0, b)]).unwrap()));
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        BEFORE_PHRASE.set(Some(Box::new(move || {
            crate::speech::edit(&workspace, &project_id, |book| {
                book.block_mut("line").unwrap().engine = Some("higgs".into());
            }).unwrap();
        })));
        cloud_order_tests::PHRASE.set(Some(Box::new(|_, _, _, _| panic!("obsolete paid phrase"))));
        let result = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope));
        assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
        assert!(BEFORE_PHRASE.take().is_none() && cloud_order_tests::PHRASE.take().is_some());
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(stored.chapters[0].blocks[0].takes, b.takes);
        assert!(stored.chapters[0].blocks[0].error.is_none());
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn cloud_preparation_errors_are_redacted_before_persistence() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |book| {
            book.settings.engine = "google".into();
            book.settings.cloud_voice = "Kore".into();
            book.settings.lang = "en".into();
            book.settings.auto_stress = false;
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &project.chapters[0].blocks[0];
        scope.selection = Some(std::sync::Arc::new(QueuedSelection::capture(&p, &project, &[(0, block)]).unwrap()));
        let tokenizer = p.models_root.join("ruaccent").join("tokenizer.json");
        let detail = format!("{}: invalid tokenizer", tokenizer.display());
        for provider in ["openrouter", "fal", "runware", "google"] {
            let safe = checked_diagnostic(&p, provider, detail.clone());
            assert!(!safe.contains(&root.path().display().to_string()));
            assert!(safe.ends_with("tokenizer.json: invalid tokenizer"));
        }
        cloud_order_tests::PHRASE.set(Some(Box::new(move |_, _, _, _| Err(detail))));
        let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
        assert!(cloud_order_tests::PHRASE.take().is_none());
        assert!(error.contains("tokenizer.json: invalid tokenizer"));
        assert!(!error.contains(&root.path().display().to_string()));
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(saved.chapters[0].blocks[0].error.as_ref().unwrap().text, error);
    }

    #[test]
    fn cloud_take_survives_a_local_narrator_edit() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.engine = "google".into();
            project.settings.lang = "en".into();
            project.settings.auto_stress = false;
            project.settings.cloud_voice = "Kore".into();
            project.settings.one_voice = true;
            project.settings.voice = Some("Anna".into());
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        scope.selection = Some(std::sync::Arc::new(QueuedSelection::capture(&p, &project, &[(0, b)]).unwrap()));
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        cloud_order_tests::PHRASE.set(Some(Box::new(move |voice, _, _, _| {
            assert_eq!(voice, "Kore");
            crate::speech::edit(&workspace, &project_id, |book| book.settings.voice = Some("Vera".into())).unwrap();
            Ok((vec![0.2; 4800], None))
        })));
        let made = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope)).unwrap();
        assert_eq!(made, [3]);
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(stored.settings.voice.as_deref(), Some("Vera"));
        assert_eq!(stored.chapters[0].blocks[0].takes[2].voice, "Kore");
    }

    #[test]
    fn new_cloud_paragraph_requires_a_choice_only_after_dictionary_projection() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.settings.lang = "en".into();
        project.settings.cloud_voice = "Kore".into();
        let mut scope = Scope { from: Some("line".into()), force: true, ..Default::default() };
        scope.selection = Some(checked_selection(&p, &project, &wanted(&project, &scope), &scope).unwrap());
        project.chapters[0].blocks.push(Block {
            id: "new".into(), engine: Some("google".into()), text: "Quiet".into(), ..Default::default()
        });
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: "mute".into(), find: "Quiet".into(), say: "...".into(), ..Default::default()
        });
        let ids = wanted(&project, &scope);
        let plan = planned_blocks(&p, &project, &ids, &scope).unwrap();
        assert_eq!(plan.iter().map(|(_, b)| b.id.as_str()).collect::<Vec<_>>(), ["line"]);
        project.dictionary.clear();
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn dormant_qwen_shares_the_active_backend_and_retains_its_own_quant() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        let engine = crate::engines::qwen_tts::ENGINE;
        project.chapters[0].blocks.push(Block {
            id: "hidden".into(), engine: Some(engine.into()), voice: Some("ryan".into()),
            text: "Next.".into(), hidden: true, ..Default::default()
        });
        let set = |name, value| crate::engines::models::set_selection(&p.models_root, name, value).unwrap();
        set("qwen_tts_quant", "Q4_K_M");
        let mut scope = Scope { force: true, ..Default::default() };
        let ids = wanted(&project, &scope);
        let selection = checked_selection(&p, &project, &ids, &scope).unwrap();
        assert_eq!(selection.blocks["line"].backend, selection.choices[&(engine.to_string(), false)].backend);
        scope.selection = Some(selection);
        project.block_mut("hidden").unwrap().hidden = false;
        set("asr_backend", "cpu");
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap().len(), 2);
        set("qwen_tts_quant", "Q8_0");
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn hidden_invalid_quant_only_matters_when_activated() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.chapters[0].blocks.push(Block {
            id: "hidden".into(), engine: Some(crate::engines::qwen_tts::ENGINE.into()),
            text: "Hello.".into(), hidden: true, ..Default::default()
        });
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu","qwen_tts_quant":"invalid"}"#).unwrap();
        let mut scope = Scope { force: true, ..Default::default() };
        let ids = wanted(&project, &scope);
        scope.selection = Some(checked_selection(&p, &project, &ids, &scope).unwrap());
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap().len(), 1);
        project.block_mut("hidden").unwrap().hidden = false;
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn successful_preparation_checks_selection_before_dictionary_keys() {
        let _language = crate::i18n::test_language("en");
        for changed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| book.settings.continuation = false).unwrap();
            let first = checked(&p, &pid, scope);
            let dictionary = crate::text::pron_dict::global_path(&p.repo_root);
            fs::create_dir_all(dictionary.parent().unwrap()).unwrap();
            let path = dictionary.clone();
            let models = p.models_root.clone();
            PREPARE.set(Some(Box::new(move || {
                fs::write(path, "{").unwrap();
                if changed {
                    crate::engines::models::set_selection(&models, "tts_backend", "vulkan").unwrap();
                }
                Ok(())
            })));
            let error = synth(&p, &pid, &first, &|_| panic!("render started")).unwrap_err();
            if changed {
                assert_eq!(error, t!("render-model-changed"));
            } else {
                assert_dictionary_diagnostic(&error, &p);
            }
            assert!(!takes_dir(&p, &pid).exists());
        }
    }

    #[test]
    fn qc_entry_reconciles_before_reading_a_broken_dictionary_and_drains_the_queue() {
        let _language = crate::i18n::test_language("en");
        for changed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |project| {
                project.settings.qc.heuristics = crate::audio::flags::CHEAP.iter().map(|key| key.to_string()).collect();
                project.settings.params.seed_mode = "fixed".into();
            }).unwrap();
            let first = checked(&p, &pid, scope.clone());
            let dictionary = crate::text::pron_dict::global_path(&p.repo_root);
            fs::create_dir_all(dictionary.parent().unwrap()).unwrap();
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let error = synth(&p, &pid, &first, &|ev| {
                if ev["stage"] == "speech_block_done" && calls.get() == 1 {
                    assert_eq!(try_queue(&pid, &checked(&p, &pid, scope.clone())), Some(1));
                    fs::write(&dictionary, "{").unwrap();
                    if changed {
                        crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
                    }
                    let path = dictionary.clone();
                    let models = p.models_root.clone();
                    BEFORE_NEXT.set(Some(Box::new(move || {
                        fs::remove_file(path).unwrap();
                        crate::engines::models::set_selection(&models, "tts_backend", "cpu").unwrap();
                    })));
                    PREPARE.set(Some(Box::new(|| Ok(()))));
                    mock_render(&calls, || {});
                }
            }).unwrap_err();
            if changed {
                assert_eq!(error, t!("render-model-changed"));
            } else {
                assert_dictionary_diagnostic(&error, &p);
            }
            assert_eq!(calls.get(), 2);
            assert!(!voicing(&pid));
        }
    }

    #[test]
    fn bulk_approval_excludes_a_reassigned_block_before_and_after_planning() {
        for during_preparation in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.block_mut("line").unwrap().text = "Edited.".into();
                book.chapters[0].blocks.push(Block { id: "next".into(), text: "Hello.".into(), ..Default::default() });
            }).unwrap();
            let scope = checked(&p, &pid, Scope::default());
            let workspace = p.workspace.clone();
            let project_id = pid.clone();
            let approve = move || {
                crate::speech::edit(&workspace, &project_id, |book| {
                    let b = book.block_mut("line").unwrap();
                    b.approved_take = b.active;
                    b.review = "approved".into();
                    b.engine = Some(crate::engines::qwen_tts::ENGINE.into());
                }).unwrap();
            };
            if during_preparation {
                PREPARE.set(Some(Box::new(move || { approve(); Ok(()) })));
            } else {
                approve();
                PREPARE.set(Some(Box::new(|| Ok(()))));
            }
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = synth(&p, &pid, &scope, &|_| {}).unwrap();
            assert_eq!(result["done"], 1);
            assert_eq!(result["skipped"], 1);
            assert_eq!(calls.get(), 1);
            let stored = crate::speech::load(&p.workspace, &pid).unwrap();
            let blocks = &stored.chapters[0].blocks;
            assert!(sp::active_approved(&blocks[0]));
            assert_eq!(blocks[0].takes.len(), 2);
            assert_eq!(blocks[1].takes.len(), 1);
        }
    }

    #[test]
    fn newly_approved_qwen_is_skipped_unless_explicitly_forced() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for mode in ["bulk", "direct", "audible", "hidden"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            let dir = qwen_tts::dir(&p.models_root);
            fs::create_dir_all(&dir).unwrap();
            for file in [qwen_tts::CODEC, qwen_tts::LIBRARY] {
                fs::write(dir.join(file), b"marker").unwrap();
            }
            fs::write(qwen_tts::talker(&p.models_root, "Q4_K_M", false).unwrap(), b"marker").unwrap();
            crate::engines::models::set_selection(&p.models_root, "qwen_tts_quant", "Q4_K_M").unwrap();
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.settings.lang = "en".into();
                let b = book.block_mut("line").unwrap();
                b.engine = Some(qwen_tts::ENGINE.into());
                b.voice = Some("ryan".into());
                book.chapters[0].blocks.push(Block { id: "next".into(), text: "Hello.".into(), ..Default::default() });
            }).unwrap();
            let scope = checked(&p, &pid, Scope {
                ids: (mode == "direct").then(|| vec!["line".into(), "next".into()]),
                force: true, ..Default::default()
            });
            let paths = p.clone();
            let project_id = pid.clone();
            PREPARE.set(Some(Box::new(move || {
                if mode == "hidden" {
                    crate::speech::edit(&paths.workspace, &project_id, |book| {
                        book.block_mut("line").unwrap().hidden = true;
                    }).unwrap();
                } else if mode != "audible" {
                    crate::speech::edit(&paths.workspace, &project_id, |book| {
                        let b = book.block_mut("line").unwrap();
                        b.review = "approved".into();
                        b.approved_take = b.active;
                    }).unwrap();
                }
                crate::engines::models::set_selection(&paths.models_root, "qwen_tts_quant", "Q8_0").unwrap();
                Ok(())
            })));
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = synth(&p, &pid, &scope, &|_| {});
            if matches!(mode, "bulk" | "hidden") {
                let result = result.unwrap();
                assert_eq!(result["done"], 1);
                assert_eq!(result["skipped"], 1);
                let stored = crate::speech::load(&p.workspace, &pid).unwrap();
                assert_eq!(stored.chapters[0].blocks[1].takes.len(), 1);
                assert_eq!(calls.get(), 1);
            } else {
                assert_eq!(result.unwrap_err(), t!("render-model-changed"));
                assert!(render_snapshot_tests::RENDER.take().is_some());
                assert_eq!(calls.get(), 0);
            }
        }
    }

    #[test]
    fn newly_silent_qwen_does_not_block_higgs_after_preparation() {
        use crate::engines::qwen_tts;
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let dir = qwen_tts::dir(&p.models_root);
        fs::create_dir_all(&dir).unwrap();
        for file in [qwen_tts::CODEC, qwen_tts::LIBRARY] {
            fs::write(dir.join(file), b"marker").unwrap();
        }
        fs::write(qwen_tts::talker(&p.models_root, "Q4_K_M", false).unwrap(), b"marker").unwrap();
        crate::engines::models::set_selection(&p.models_root, "qwen_tts_quant", "Q4_K_M").unwrap();
        crate::speech::edit(&p.workspace, &pid, |book| {
            book.settings.lang = "en".into();
            book.chapters[0].blocks.push(Block {
                id: "qwen".into(), text: "Hello.".into(), engine: Some(qwen_tts::ENGINE.into()),
                voice: Some("ryan".into()), ..Default::default()
            });
        }).unwrap();
        let scope = checked(&p, &pid, Scope { force: true, ..Default::default() });
        let paths = p.clone();
        let project_id = pid.clone();
        PREPARE.set(Some(Box::new(move || {
            crate::speech::edit(&paths.workspace, &project_id, |book| {
                book.block_mut("qwen").unwrap().text = "[pause 50ms]".into();
            }).unwrap();
            crate::engines::models::set_selection(&paths.models_root, "qwen_tts_quant", "Q8_0").unwrap();
            Ok(())
        })));
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        let result = synth(&p, &pid, &scope, &|_| {}).unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(result["done"], 1);
        assert_eq!(result["skipped"], 1);
    }

    #[test]
    fn preparation_conflict_does_not_drop_the_next_checked_request() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let first = checked(&p, &pid, scope.clone());
        let dir = p.models_root.join("higgs-q6_k");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("q6_k.gguf"), b"marker").unwrap();
        let paths = p.clone();
        let project_id = pid.clone();
        PREPARE.set(Some(Box::new(move || {
            fs::write(paths.models_root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
            let next = checked(&paths, &project_id, scope);
            assert_eq!(try_queue(&project_id, &next), Some(1));
            PREPARE.set(Some(Box::new(|| {
                crate::i18n::set_language("fr").unwrap();
                Ok(())
            })));
            Err("component preparation failed".into())
        })));
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        assert_eq!(synth(&p, &pid, &first, &|_| {}).unwrap_err(), t!("render-model-changed"));
        crate::i18n::set_language("en").unwrap();
        assert_eq!(calls.get(), 1);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &project.chapters[0].blocks[0];
        assert_eq!(b.takes.len(), 3);
        assert_eq!(b.takes[2].engine, "higgs:q6_k");
        assert!(b.error.is_none() && !voicing(&pid));
    }

    #[test]
    fn google_rejection_reconciles_the_selection_and_preserves_the_next_request() {
        let _language = crate::i18n::test_language("en");
        for change in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, local) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.settings.engine = "google".into();
                book.settings.cloud_voice = "Kore".into();
                book.settings.lang = "en".into();
                book.settings.auto_stress = false;
                book.block_mut("line").unwrap().engine = Some("higgs".into());
                book.chapters[0].blocks.push(Block { id: "paid".into(), text: "Hello.".into(), ..Default::default() });
            }).unwrap();
            let first = checked(&p, &pid, local.clone());
            let paths = p.clone();
            let project_id = pid.clone();
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            PREPARE.set(Some(Box::new(move || {
                let book = crate::speech::load(&paths.workspace, &project_id).unwrap();
                let blocks: Vec<_> = book.blocks().enumerate().collect();
                let queued = QueuedSelection::capture(&paths, &book, &blocks).unwrap();
                let mixed = Scope { selection: Some(std::sync::Arc::new(queued)), force: true, ..Default::default() };
                let keys = scope_keys(&paths, &book, &blocks, &mixed).unwrap();
                let settings = paths.models_root.join("active.json");
                cloud_order_tests::PREFETCH.set(Some(Box::new(move |_, _, _, _| {
                    if change {
                        fs::write(settings, r#"{"tts":"q8_0","tts_backend":"vulkan"}"#).unwrap();
                    }
                    Err("provider rejected order".into())
                })));
                let error = prefetch_checked(&paths, &project_id, &book, &blocks, &keys, &mixed, &|_| {})
                    .err().expect("rejected prefetch");
                assert!(cloud_order_tests::PREFETCH.take().is_none());
                if change {
                    assert_eq!(error, QUEUED_MODEL_CHANGED);
                    fs::write(paths.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
                    assert_eq!(try_queue(&project_id, &checked(&paths, &project_id, local)), Some(1));
                    PREPARE.set(Some(Box::new(|| Ok(()))));
                } else {
                    assert_eq!(error, "provider rejected order");
                }
                Err(error)
            })));
            let error = synth(&p, &pid, &first, &|_| {}).unwrap_err();
            if change {
                assert_eq!(error, t!("render-model-changed"));
                assert_eq!(calls.get(), 1);
            } else {
                assert_eq!(error, "provider rejected order");
                assert!(render_snapshot_tests::RENDER.take().is_some());
                assert_eq!(calls.get(), 0);
            }
        }
    }

    #[test]
    fn google_visibility_at_prefetch_supersedes_visibility_during_preparation() {
        for restored in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.settings.engine = "google".into();
                book.settings.cloud_voice = "Kore".into();
                book.settings.lang = "en".into();
                book.settings.auto_stress = false;
            }).unwrap();
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let blocks: Vec<_> = project.blocks().enumerate().collect();
            let selection = QueuedSelection::capture(&p, &project, &blocks).unwrap();
            let mut scope = Scope { selection: Some(std::sync::Arc::new(selection)), force: true, ..Default::default() };
            scope.execution_plan(&project, &blocks, &blocks);
            let keys = scope_keys(&p, &project, &blocks, &scope).unwrap();
            crate::speech::edit(&p.workspace, &pid, |book| book.block_mut("line").unwrap().hidden = restored).unwrap();
            let during = crate::speech::load(&p.workspace, &pid).unwrap();
            let eligible = scope.selection.as_ref().unwrap().execution_blocks(&during, &scope).unwrap();
            assert_eq!(eligible.is_empty(), restored);
            scope.prepared_components = required_components(&p, &during, &eligible, &scope).unwrap();
            crate::speech::edit(&p.workspace, &pid, |book| book.block_mut("line").unwrap().hidden = !restored).unwrap();
            cloud_order_tests::PREFETCH.set(Some(Box::new(|_, _, wants, _| {
                assert_eq!(wants.len(), 1);
                assert_eq!(wants[0].n, 3);
                Ok(())
            })));
            let dispatched = prefetch_checked(&p, &pid, &project, &blocks, &keys, &scope, &|_| {}).unwrap();
            assert_eq!(cloud_order_tests::PREFETCH.take().is_none(), restored);
            assert_eq!(dispatched.contains("line"), restored);
        }
    }

    #[test]
    fn hidden_google_paragraph_needs_no_stress_preparation() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |book| {
            book.settings.engine = "google".into();
            book.settings.cloud_voice = "Kore".into();
            book.settings.lang = "en".into();
            book.settings.auto_stress = true;
            book.chapters[0].blocks.push(Block {
                id: "obsolete".into(), text: "На горе стоит замок.".into(), lang: "ru".into(), ..Default::default()
            });
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let blocks: Vec<_> = project.blocks().enumerate().collect();
        let selection = QueuedSelection::capture(&p, &project, &blocks).unwrap();
        let scope = Scope { selection: Some(std::sync::Arc::new(selection)), force: true, ..Default::default() };
        let keys = scope_keys(&p, &project, &blocks, &scope).unwrap();
        crate::speech::edit(&p.workspace, &pid, |book| book.block_mut("obsolete").unwrap().hidden = true).unwrap();
        cloud_order_tests::PREFETCH.set(Some(Box::new(|_, _, wants, _| {
            assert_eq!(wants.len(), 1);
            assert_eq!(wants[0].n, 3);
            Ok(())
        })));
        let dispatched = prefetch_checked(&p, &pid, &project, &blocks, &keys, &scope, &|_| {}).unwrap();
        assert!(dispatched.contains("line") && !dispatched.contains("obsolete"));
        assert!(cloud_order_tests::PREFETCH.take().is_none());
    }

    #[test]
    fn changed_google_order_is_filtered_again_before_send() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.engine = "google".into();
            project.settings.cloud_voice = "Kore".into();
            project.settings.lang = "en".into();
            project.settings.auto_stress = false;
            project.chapters[0].blocks.push(Block { id: "other".into(), text: "Other.".into(), ..Default::default() });
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let blocks: Vec<_> = project.blocks().enumerate().collect();
        let selection = QueuedSelection::capture(&p, &project, &blocks).unwrap();
        let scope = Scope { selection: Some(std::sync::Arc::new(selection)), force: true, ..Default::default() };
        let keys = scope_keys(&p, &project, &blocks, &scope).unwrap();
        let workspace = p.workspace.clone();
        let project_id = pid.clone();
        AFTER_ORDER.set(Some(Box::new(move || {
            crate::speech::edit(&workspace, &project_id, |book| book.block_mut("line").unwrap().hidden = true).unwrap();
        })));
        cloud_order_tests::PREFETCH.set(Some(Box::new(|_, _, wants, _| {
            assert_eq!(wants.len(), 1);
            assert_eq!(wants[0].n, 1);
            Ok(())
        })));
        let dispatched = prefetch_checked(&p, &pid, &project, &blocks, &keys, &scope, &|_| {}).unwrap();
        assert!(dispatched.contains("other") && !dispatched.contains("line"));
        assert!(cloud_order_tests::PREFETCH.take().is_none());
    }

    #[test]
    fn google_checks_the_local_choice_inside_the_batch_send_callback() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.engine = "google".into();
            project.settings.cloud_voice = "Kore".into();
            project.settings.lang = "en".into();
            project.block_mut("line").unwrap().engine = Some("higgs".into());
            project.chapters[0].blocks.push(Block { id: "paid".into(), text: "Hello.".into(), ..Default::default() });
        }).unwrap();
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let blocks: Vec<_> = project.blocks().enumerate().collect();
        let selection = QueuedSelection::capture(&p, &project, &blocks).unwrap();
        let scope = Scope { selection: Some(std::sync::Arc::new(selection)), force: true, ..Default::default() };
        let keys = scope_keys(&p, &project, &blocks, &scope).unwrap();
        let sends = Cell::new(0);
        let execution = Scope {
            execution_text: Some(std::sync::Arc::new(project.blocks().map(|b| (b.id.clone(), b.text.clone())).collect())), ..scope.clone()
        };
        let mut edited = project.clone();
        edited.chapters[0].blocks.push(Block {
            id: "later".into(), engine: Some(crate::engines::qwen_tts::ENGINE.into()),
            text: "Later.".into(), ..Default::default()
        });
        execution.selection.as_ref().unwrap().verify_dispatch(&p, &edited, &execution).unwrap();
        let local = checked(&p, &pid, Scope { force: true, ids: Some(vec!["line".into()]), ..Default::default() });
        for neighbour in [false, true] {
            if neighbour {
                fs::create_dir_all(p.models_root.join("higgs-q6_k")).unwrap();
                fs::write(p.models_root.join("higgs-q6_k/q6_k.gguf"), b"marker").unwrap();
            }
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            PREPARE.set(Some(Box::new(|| Ok(()))));
            cloud_order_tests::PREFETCH.set(Some(Box::new(|_, _, _, _| panic!("paid dispatch"))));
            let error = synth(&p, &pid, &local, &|ev| {
                if ev["stage"] == "speech_block_done" && calls.get() == 1 {
                    assert_eq!(try_queue(&pid, &scope), Some(1));
                    assert_eq!(try_queue(&pid, &local), Some(2));
                    let path = p.models_root.join("higgs-q8_0");
                    let offline = root.path().join("offline");
                    fs::rename(&path, &offline).unwrap();
                    let refusal = send_checked_batch(&p, &pid, &execution, || panic!("paid dispatch")).unwrap_err();
                    assert!(refusal.starts_with(QUEUED_UNAVAILABLE));
                    PREPARE.set(Some(Box::new(move || {
                        fs::rename(offline, path).unwrap();
                        Ok(())
                    })));
                    mock_render(&calls, || {});
                }
            }).unwrap_err();
            assert_eq!(error, t!("render-higgs-model-missing", path = "Higgs GGUF"));
            assert!(cloud_order_tests::PREFETCH.take().is_some());
            assert_eq!(calls.get(), 2);
        }
        for changed in [false, true] {
            let phrase = || (blocks[1].1, crate::app::google::Want { text: "Hello.".into(), style: String::new(), n: 1 });
            let result = dispatch_prefetch(&p, &pid, &scope, &keys, vec![phrase(), phrase()], |requests| {
                assert_eq!(requests.len(), 1);
                if changed {
                    fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"gpu"}"#).unwrap();
                }
                send_checked_batch(&p, &pid, &scope, || {
                    sends.set(sends.get() + 1);
                    Ok(())
                })
            });
            if changed {
                assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
            } else {
                assert!(result.unwrap().contains("paid"));
            }
            assert_eq!(sends.get(), 1);
        }
    }

    #[test]
    fn from_scope_accepts_compatible_moved_and_new_blocks_and_ignores_hidden_edits() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        let paragraph = |id: &str| Block { id: id.into(), text: "Hello.".into(), ..Default::default() };
        project.chapters[0].blocks.insert(0, paragraph("moved"));
        project.chapters[0].blocks.push(Block { hidden: true, ..paragraph("hidden") });
        let mut scope = Scope { from: Some("line".into()), force: true, ..Default::default() };
        scope.selection = Some(checked_selection(&p, &project, &wanted(&project, &scope), &scope).unwrap());
        project.block_mut("hidden").unwrap().engine = Some(crate::engines::models::DRAMA_TTS.into());
        project.chapters[0].blocks.swap(0, 1);
        project.chapters[0].blocks.push(paragraph("new"));
        let ids = wanted(&project, &scope);
        let plan = planned_blocks(&p, &project, &ids, &scope).unwrap();
        assert_eq!(plan.iter().map(|(_, b)| b.id.as_str()).collect::<Vec<_>>(), ["line", "moved", "new"]);
        project.block_mut("new").unwrap().engine = Some(crate::engines::qwen_tts::ENGINE.into());
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    fn checked(p: &SpeechPaths, pid: &str, mut scope: Scope) -> Scope {
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let (selection, targets) = checked_order(p, &project, &wanted(&project, &scope), &scope).unwrap();
        scope.selection = Some(selection);
        scope.submitted = targets;
        scope
    }

    #[test]
    fn independent_requests_cannot_replace_the_approved_take_or_each_others_choice() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| project.block_mut("line").unwrap().review = "approved".into()).unwrap();
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        let settings = p.models_root.join("active.json");
        let dir = p.models_root.join("higgs-q6_k");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("q6_k.gguf"), b"marker").unwrap();
        let first = checked(&p, &pid, scope.clone());
        fs::write(&settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        let second = checked(&p, &pid, scope);
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        let run = |scope: &Scope| voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(scope));
        assert_eq!(run(&first).unwrap_err(), QUEUED_MODEL_CHANGED);
        assert_eq!(calls.get(), 0);
        assert!(crate::speech::load(&p.workspace, &pid).unwrap() == before);
        assert!(!takes_dir(&p, &pid).exists());
        fs::write(&settings, r#"{"tts":"q6_k","tts_backend":"cpu","qwen_tts_quant":"Q8_0","asr_backend":"gpu"}"#).unwrap();
        assert_eq!(run(&second).unwrap(), [3]);
        assert_eq!(calls.get(), 1);
        let after = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &after.chapters[0].blocks[0];
        assert_eq!(b.takes[2].engine, "higgs:q6_k");
        assert!(b.takes.starts_with(&before.chapters[0].blocks[0].takes));
        assert_eq!((b.active, sp::approved_number(b)), (Some(1), Some(1)));
    }

    #[test]
    fn changed_quant_cannot_hide_behind_a_ready_take_or_switch_to_cloud() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut scope) = fixture(root.path());
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let original_key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.block_mut("line").unwrap().takes[0].key = original_key;
        }).unwrap();
        let settings = p.models_root.join("active.json");
        let dir = p.models_root.join("higgs-q6_k");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("q6_k.gguf"), b"marker").unwrap();
        fs::write(&settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        scope.force = false;
        let scope = checked(&p, &pid, scope);
        fs::write(&settings, r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let run = || synth(&p, &pid, &scope, &|_| panic!()).unwrap_err();
        assert_eq!(run(), t!("render-model-changed"));
        crate::speech::edit(&p.workspace, &pid, |project| project.settings.engine = "google".into()).unwrap();
        assert_eq!(run(), t!("render-model-changed"));
        assert!(!p.workspace.join(&pid).join("cloud").exists());
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn ready_local_request_can_follow_text_edits_but_not_a_cloud_switch() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut scope) = fixture(root.path());
        scope.force = false;
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.block_mut("line").unwrap().takes[0].key = key;
        }).unwrap();
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        let ids = wanted(&before, &scope);
        assert!(planned_blocks(&p, &before, &ids, &scope).unwrap().is_empty());
        let scope = checked(&p, &pid, scope);
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.block_mut("line").unwrap().text = "Updated.".into();
        }).unwrap();
        let edited = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(planned_blocks(&p, &edited, &ids, &scope).unwrap().len(), 1);
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        assert_eq!(voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope)).unwrap(), [3]);
        assert_eq!(calls.get(), 1);
        crate::speech::edit(&p.workspace, &pid, |project| {
            *project = before;
            project.settings.engine = "google".into();
            project.settings.cloud_voice = "test".into();
        }).unwrap();
        assert_eq!(synth(&p, &pid, &scope, &|_| panic!()).unwrap_err(), t!("render-model-changed"));
        assert!(!p.workspace.join(&pid).join("cloud").exists());
    }

    #[test]
    fn pause_only_reassignment_skips_the_block_without_hiding_a_spoken_switch() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.chapters[0].blocks.push(Block { id: "next".into(), text: "Next.".into(), ..Default::default() });
        let mut scope = Scope { force: true, ..Default::default() };
        let ids = wanted(&project, &scope);
        scope.selection = Some(checked_selection(&p, &project, &ids, &scope).unwrap());
        let b = project.block_mut("line").unwrap();
        b.text = "[pause 50ms]".into();
        b.engine = Some(crate::engines::models::DRAMA_TTS.into());
        let queued = scope.selection.as_ref().unwrap();
        for plan in [planned_blocks(&p, &project, &ids, &scope).unwrap(), queued.execution_blocks(&project, &scope).unwrap()] {
            assert_eq!(plan.iter().map(|(_, b)| b.id.as_str()).collect::<Vec<_>>(), ["next"]);
        }
        project.block_mut("line").unwrap().text = "(тихо)".into();
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn temporary_audio_diagnostics_are_relative() {
        let root = tempfile::tempdir().unwrap();
        let (p, _, _) = fixture(root.path());
        let wav = std::env::temp_dir().join("acpp-sample.wav").display().to_string();
        for path in [wav.clone(), wav.replace('\\', "/")] {
            let message = checked_diagnostic(&p, crate::engines::audio8::ENGINE, format!("{path}: malformed WAV"));
            assert!(!message.contains(&path));
            assert!(message.ends_with("acpp-sample.wav: malformed WAV"));
        }
    }

    #[test]
    fn superseded_last_take_checks_the_first_engine_and_drains_the_next_order() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for qwen_first in [false, true] {
            for conflict in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (p, pid, direct) = fixture(root.path());
                crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
                crate::speech::edit(&p.workspace, &pid, |book| {
                    book.settings.lang = "en".into();
                    book.settings.qc.asr_check = false;
                    book.settings.qc.similarity = false;
                    let last = book.block_mut("line").unwrap();
                    last.review = "approved".into();
                    last.approved_take = Some(1);
                    book.chapters[0].blocks.insert(0, Block {
                        id: "first".into(), text: "First.".into(), ..Default::default()
                    });
                    let qwen = book.block_mut(if qwen_first { "first" } else { "line" }).unwrap();
                    qwen.engine = Some(qwen_tts::ENGINE.into());
                    qwen.voice = Some("ryan".into());
                }).unwrap();
                let before = crate::speech::load(&p.workspace, &pid).unwrap();
                let order = checked(&p, &pid, Scope {
                    ids: Some(vec!["first".into(), "line".into()]), ..direct.clone()
                });
                let next = checked(&p, &pid, direct);
                let calls = Rc::new(Cell::new(0));
                PREPARE.set(Some(Box::new(|| Ok(()))));
                let result = synth(&p, &pid, &order, &|event| {
                    if event["stage"] != "speech_synth" {
                        return;
                    }
                    if calls.get() != 1 {
                        mock_render(&calls, || {});
                        return;
                    }
                    assert_eq!(try_queue(&pid, &next), Some(1));
                    PREPARE.set(Some(Box::new(|| Ok(()))));
                    let paths = p.clone();
                    let project_id = pid.clone();
                    mock_render(&calls, move || {
                        let (key, value) = if !conflict { ("asr_backend", "cpu") }
                            else if qwen_first { ("qwen_tts_quant", "Q8_0") }
                            else { ("tts", "q6_k") };
                        crate::engines::models::set_selection(&paths.models_root, key, value).unwrap();
                        crate::speech::edit(&paths.workspace, &project_id, |book| {
                            book.block_mut("line").unwrap().direction = "quiet".into();
                        }).unwrap();
                    });
                });
                if conflict {
                    assert_eq!(result.unwrap_err(), t!("render-model-changed"));
                } else {
                    let report = result.unwrap();
                    assert_eq!(report["skipped"], 1);
                    assert_eq!(report["done"], 2);
                }
                assert_eq!(calls.get(), 3);
                let saved = crate::speech::load(&p.workspace, &pid).unwrap();
                let last = &saved.chapters[0].blocks[1];
                assert!(last.takes.starts_with(&before.chapters[0].blocks[1].takes));
                assert_eq!(last.takes.len(), 3);
                assert_eq!((last.active, last.approved_take), (Some(1), Some(1)));
                assert_eq!(last.direction, "quiet");
                assert!(last.error.is_none());
            }
        }
    }

    #[test]
    fn hidden_final_block_does_not_hide_an_earlier_quant_change() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for conflict in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.settings.lang = "en".into();
                book.settings.qc.asr_check = false;
                book.settings.qc.similarity = false;
                book.chapters[0].blocks.insert(0, Block {
                    id: "first".into(), text: "Hello.".into(), engine: Some(qwen_tts::ENGINE.into()),
                    voice: Some("ryan".into()), ..Default::default()
                });
            }).unwrap();
            let scope = checked(&p, &pid, Scope { force: true, ..Default::default() });
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let result = synth(&p, &pid, &scope, &|event| {
                if event["stage"] == "speech_block_done" {
                    crate::speech::edit(&p.workspace, &pid, |book| book.block_mut("line").unwrap().hidden = true).unwrap();
                    let (key, value) = if conflict { ("qwen_tts_quant", "Q8_0") } else { ("asr_backend", "cpu") };
                    crate::engines::models::set_selection(&p.models_root, key, value).unwrap();
                }
            });
            assert_eq!(calls.get(), 1);
            if conflict {
                assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            } else {
                assert_eq!(result.unwrap()["skipped"], 1);
            }
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(saved.chapters[0].blocks[1].takes.len(), 2);
        }
    }

    #[test]
    fn late_ruaccent_rekeys_the_attempt_and_readmits_only_current_blocks() {
        use crate::engines::qwen_tts;
        for change in ["none", "hidden", "approved", "edited", "backend"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, mut scope) = fixture(root.path());
            fs::create_dir_all(&p.voices_dir).unwrap();
            crate::audio::wavio::write_mono_f32(&p.voices_dir.join("Reader.wav"), &[0.1; 4800], SR).unwrap();
            fs::write(p.voices_dir.join("Reader.txt"), "Пример.").unwrap();
            let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-base-ru:Q4_K_M", "cpu");
            crate::speech::edit(&p.workspace, &pid, |book| {
                book.settings.engine = qwen_tts::ENGINE_STRESS.into();
                book.settings.lang = "ru".into();
                book.settings.auto_stress = true;
                let line = book.block_mut("line").unwrap();
                line.text = "На горе стоит замок.".into();
                line.voice = Some("Reader".into());
            }).unwrap();
            scope.force = false;
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let blocks: Vec<_> = project.blocks().enumerate().collect();
            let line = blocks[0].1;
            scope.selection = Some(std::sync::Arc::new(QueuedSelection::capture(&p, &project, &blocks).unwrap()));
            scope.execution_plan(&project, &blocks, &blocks);
            let before = block_key(&p, &project, line).unwrap();
            let mut series = BTreeMap::from([("line".to_string(), RenderSeries {
                block: line.clone(), key: before.clone(), higgs: None,
            })]);
            let workspace = p.workspace.clone();
            let project_id = pid.clone();
            let models = p.models_root.clone();
            INSTALL.set(Some(Box::new(move |missing| {
                assert!(missing.contains(&crate::engines::stress::COMPONENT));
                let tiny = models.join("ruaccent/nn/nn_omograph/tiny2");
                fs::create_dir_all(&tiny).unwrap();
                fs::write(tiny.join("model.onnx"), b"marker").unwrap();
                fs::write(tiny.join("tokenizer.json"), b"marker").unwrap();
                if change == "backend" {
                    crate::engines::models::set_selection(&models, "tts_backend", "vulkan").unwrap();
                } else if change != "none" {
                    crate::speech::edit(&workspace, &project_id, |book| {
                        let line = book.block_mut("line").unwrap();
                        match change {
                            "hidden" => line.hidden = true,
                            "approved" => line.review = "approved".into(),
                            "edited" => line.direction = "quiet".into(),
                            _ => unreachable!(),
                        }
                    })?;
                }
                Ok(())
            })));
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = crate::engines::with_prepared(&p.repo_root, &p.models_root, &plan, || {
                render_series(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope), &mut series)
            });
            assert!(INSTALL.take().is_none());
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            let current = &saved.chapters[0].blocks[0];
            if change == "none" {
                assert_eq!(result.unwrap(), [3]);
                assert_eq!(calls.get(), 1);
                let after = block_key(&p, &saved, current).unwrap();
                assert_ne!(before, after);
                assert_eq!(current.takes[2].key, after);
            } else {
                assert!(render_snapshot_tests::RENDER.take().is_some());
                assert_eq!(calls.get(), 0);
                assert_eq!(current.takes, line.takes);
                if change == "backend" {
                    assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
                } else {
                    assert!(result.unwrap().is_empty());
                }
            }
        }
    }

    #[test]
    fn ru2_render_does_not_request_the_legacy_download() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.settings.lang = "ru".into();
        project.settings.auto_stress = true;
        project.block_mut("line").unwrap().text = "На горе стоит замок.".into();
        let blocks: Vec<_> = project.blocks().enumerate().collect();
        for version in ["v2", "v1"] {
            crate::engines::models::set_selection(&p.models_root, "ruaccent_version", version).unwrap();
            let required = required_components(&p, &project, &blocks, &scope).unwrap();
            assert!(required.contains("onnxruntime"));
            assert_eq!(required.contains(crate::engines::stress::COMPONENT), version == "v1");
        }
    }

    #[test]
    fn stress_requirements_are_rechecked_before_render_without_overriding_conflicts() {
        for enabled in [true, false] {
            for conflict in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (p, pid, scope) = fixture(root.path());
                crate::speech::edit(&p.workspace, &pid, |book| {
                    book.settings.lang = "ru".into();
                    book.settings.auto_stress = enabled;
                    book.block_mut("line").unwrap().text = "На горе стоит замок.".into();
                }).unwrap();
                let mut scope = checked(&p, &pid, scope);
                let project = crate::speech::load(&p.workspace, &pid).unwrap();
                let blocks: Vec<_> = project.blocks().enumerate().collect();
                scope.execution_plan(&project, &blocks, &blocks);
                let workspace = p.workspace.clone();
                let project_id = pid.clone();
                PREPARE.set(Some(Box::new(move || {
                    crate::speech::edit(&workspace, &project_id, |book| book.settings.auto_stress = !enabled)?;
                    Ok(())
                })));
                let PreparedScope { ids, components: prepared, .. } = prepare_scope(&p, &pid, &project, &blocks, &["higgs"], &scope, &|_| {}).unwrap();
                assert!(ids.contains("line"));
                assert_eq!(prepared.contains("onnxruntime"), !enabled);
                scope.prepared_components = prepared;
                crate::speech::edit(&p.workspace, &pid, |book| book.settings.auto_stress = enabled).unwrap();
                if conflict {
                    crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
                }
                INSTALL.set(Some(Box::new(|missing| {
                    assert_eq!(missing.len(), 2);
                    assert!(missing.contains(&"onnxruntime"));
                    assert!(missing.contains(&crate::engines::stress::COMPONENT));
                    Ok(())
                })));
                let calls = Rc::new(Cell::new(0));
                mock_render(&calls, || {});
                let result = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope));
                assert_eq!(INSTALL.take().is_none(), enabled && !conflict);
                if conflict {
                    render_snapshot_tests::RENDER.take();
                    assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
                    assert_eq!(calls.get(), 0);
                } else {
                    assert_eq!(result.unwrap(), vec![3]);
                    assert_eq!(calls.get(), 1);
                }
            }
        }
    }

    #[test]
    fn qwen_installation_matches_only_the_queued_talkers() {
        use crate::engines::{acpp, qwen_tts};
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let dir = qwen_tts::dir(&p.models_root);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(qwen_tts::CODEC), b"marker").unwrap();
        for base in [false, true] {
            fs::write(qwen_tts::talker(&p.models_root, "Q4_K_M", base).unwrap(), b"marker").unwrap();
        }
        crate::engines::models::set_selection(&p.models_root, "qwen_tts_quant", "Q4_K_M").unwrap();
        let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
        book.settings.engine = qwen_tts::ENGINE.into();
        book.settings.lang = "en".into();
        book.block_mut("line").unwrap().voice = Some("Reader".into());
        book.chapters[0].blocks.push(Block {
            id: "preset".into(), text: "Next.".into(), voice: Some("ryan".into()), ..Default::default()
        });
        let blocks: Vec<_> = book.blocks().enumerate().collect();
        let server = acpp::component(acpp::build_for("cpu").unwrap());
        let native = "qwen3-tts-engine";
        for (order, expected) in [
            (&blocks[..1], vec![server]), (&blocks[1..], vec![native]), (&blocks[..], vec![server, native]),
        ] {
            let selection = QueuedSelection::capture(&p, &book, order).unwrap();
            let scope = Scope { selection: Some(std::sync::Arc::new(selection)), ..Default::default() };
            INSTALL.set(Some(Box::new(move |missing| {
                assert_eq!(missing.len(), expected.len());
                assert!(expected.iter().all(|id| missing.contains(id)));
                Ok(())
            })));
            let required = required_components(&p, &book, order, &scope).unwrap();
            scope.ensure_missing(&p, &required, &|_| {}).unwrap();
            assert!(INSTALL.take().is_none());
        }
    }

    #[test]
    fn base_only_clone_is_prepared_after_source_switch_or_temporary_hiding() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for temporarily_hidden in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            let dir = qwen_tts::dir(&p.models_root);
            crate::engines::ready_binding_fixture(root.path(), "qwen-base:Q4_K_M", "cpu");
            fs::create_dir_all(&p.voices_dir).unwrap();
            crate::audio::wavio::write_mono_f32(&p.voices_dir.join("Reader.wav"), &[0.1; 4800], SR).unwrap();
            fs::write(p.voices_dir.join("Reader.txt"), "Hello.").unwrap();
            let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
            book.settings.lang = "en".into();
            book.settings.continuation = true;
            book.block_mut("line").unwrap().voice = Some("Reader".into());
            book.chapters[0].blocks.push(Block { id: "other".into(), text: "Other.".into(), ..Default::default() });
            book.chapters[0].blocks.push(Block {
                id: "clone".into(), text: "Next.".into(), engine: Some(qwen_tts::ENGINE.into()),
                voice: Some("Reader".into()), active: Some(1),
                takes: vec![Take { n: 1, file: "old.flac".into(), key: "stale".into(), ..Default::default() }],
                ..Default::default()
            });
            if !temporarily_hidden {
                let key = block_key(&p, &book, &book.chapters[0].blocks[2]).unwrap();
                book.block_mut("clone").unwrap().takes[0].key = key;
            }
            crate::speech::save(&p.workspace, &pid, &book).unwrap();
            let scope = checked(&p, &pid, Scope {
                ids: Some(vec!["other".into(), "clone".into()]), ..Default::default()
            });
            let workspace = p.workspace.clone();
            let project_id = pid.clone();
            PREPARE.set(Some(Box::new(move || {
                if temporarily_hidden {
                    crate::speech::edit(&workspace, &project_id, |book| book.block_mut("clone").unwrap().hidden = true)?;
                }
                Ok(())
            })));
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = synth(&p, &pid, &scope, &|event| {
                if event["stage"] == "speech_block_done" && event["block"] == "other" {
                    crate::speech::edit(&p.workspace, &pid, |book| {
                        if temporarily_hidden {
                            book.block_mut("clone").unwrap().hidden = false;
                        } else {
                            book.block_mut("line").unwrap().active = Some(2);
                        }
                    }).unwrap();
                    PREPARE.set(Some(Box::new(|| Ok(()))));
                    mock_render(&calls, || assert!(PREPARE.take().is_none()));
                }
            }).unwrap();
            assert_eq!(result["done"], 2);
            assert_eq!(calls.get(), 2);
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            let clone = &saved.chapters[0].blocks[2];
            assert_eq!(clone.takes.len(), 2);
            assert_eq!(clone.takes[1].key, block_key(&p, &saved, clone).unwrap());
            assert!(!dir.join(qwen_tts::LIBRARY).exists());
        }
    }

    #[test]
    fn ready_qwen_clone_only_requires_base_when_its_continuation_changes() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for (pinned, restore) in [(false, false), (true, false), (false, true)] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, direct) = fixture(root.path());
            let dir = qwen_tts::dir(&p.models_root);
            fs::create_dir_all(&dir).unwrap();
            for file in [qwen_tts::CODEC, qwen_tts::LIBRARY] {
                fs::write(dir.join(file), b"marker").unwrap();
            }
            fs::write(qwen_tts::talker(&p.models_root, "Q4_K_M", false).unwrap(), b"marker").unwrap();
            crate::engines::models::set_selection(&p.models_root, "qwen_tts_quant", "Q4_K_M").unwrap();
            fs::create_dir_all(&p.voices_dir).unwrap();
            crate::audio::wavio::write_mono_f32(&p.voices_dir.join("Reader.wav"), &[0.1; 4800], SR).unwrap();
            fs::write(p.voices_dir.join("Reader.txt"), "Hello.").unwrap();
            let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
            book.settings.lang = "en".into();
            book.settings.continuation = true;
            book.settings.voice = Some("Reader".into());
            book.block_mut("line").unwrap().engine = Some(qwen_tts::ENGINE.into());
            book.chapters[0].blocks.insert(0, Block {
                id: "first".into(), text: "First.".into(), active: Some(1), pinned: pinned.then_some(1),
                takes: vec![Take { n: 1, file: "old.flac".into(), key: "stale".into(), ..Default::default() }],
                ..Default::default()
            });
            let key = block_key(&p, &book, &book.chapters[0].blocks[1]).unwrap();
            book.block_mut("line").unwrap().takes[0].key = key;
            crate::speech::save(&p.workspace, &pid, &book).unwrap();
            let ids = wanted(&book, &direct);
            let (selection, targets) = checked_order(&p, &book, &ids, &direct).unwrap();
            assert_eq!(targets[0].key, "qwen-base:Q4_K_M");
            let missing = selection.ready(&p, &book, &planned_blocks(&p, &book, &ids, &direct).unwrap()).unwrap_err();
            assert!(missing.contains("qwen-base:Q4_K_M"), "{missing}");
            let ready = checked(&p, &pid, Scope { force: false, ..direct });
            assert_eq!(synth(&p, &pid, &ready, &|_| panic!()).unwrap()["skipped"], 1);
            crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
            assert_eq!(synth(&p, &pid, &ready, &|_| panic!()).unwrap_err(), t!("render-model-changed"));
            crate::engines::models::set_selection(&p.models_root, "tts_backend", "cpu").unwrap();
            let scope = checked(&p, &pid, Scope::default());
            let restored = restore.then(|| {
                let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-base:Q4_K_M", "cpu");
                crate::engines::models::set_selection(&p.models_root, "tts", "q8_0").unwrap();
                plan
            });
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = synth(&p, &pid, &scope, &|event| {
                if !pinned && event["stage"] == "speech_block_done" {
                    let paths = p.clone();
                    let project = book.clone();
                    let selection = selection.clone();
                    let restored = restored.clone();
                    PREPARE.set(Some(Box::new(move || {
                        let ready = || selection.ready(&paths, &project, &[(1, &project.chapters[0].blocks[1])]);
                        match restored {
                            Some(plan) => crate::engines::with_prepared(&paths.repo_root, &paths.models_root, &plan, ready)?,
                            None => ready()?,
                        }
                        Err("deferred preparation failed".into())
                    })));
                }
            });
            assert_eq!(calls.get(), 1);
            if restore {
                assert_eq!(result.unwrap_err(), "deferred preparation failed");
                assert!(PREPARE.take().is_none());
            } else if pinned {
                assert_eq!(result.unwrap()["skipped"], 1);
            } else {
                assert_eq!(result.unwrap_err(), missing);
            }
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(saved.chapters[0].blocks[1], book.chapters[0].blocks[1]);
        }
    }

    #[test]
    fn offline_custom_continuation_rechecks_the_preceding_take_without_loading_higgs() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for pinned in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
            fs::write(p.models_root.join("active.json"), json!({
                "tts":"q6_k", "tts_backend":"cpu", "qwen_tts_quant":"Q4_K_M", "higgs_model":root.path().join("offline")
            }).to_string()).unwrap();
            let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
            project.settings.continuation = true;
            project.settings.lang = "en".into();
            project.block_mut("line").unwrap().voice = Some("ryan".into());
            project.chapters[0].blocks.insert(0, Block {
                id: "first".into(), text: "Hello.".into(), engine: Some(qwen_tts::ENGINE.into()),
                voice: Some("ryan".into()), active: Some(1), pinned: pinned.then_some(1),
                takes: vec![Take { n: 1, file: "old.flac".into(), key: "stale".into(), ..Default::default() }],
                ..Default::default()
            });
            let key = block_key(&p, &project, &project.chapters[0].blocks[1]).unwrap();
            project.block_mut("line").unwrap().takes[0].key = key;
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let scope = checked(&p, &pid, Scope::default());
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = synth(&p, &pid, &scope, &|_| {});
            assert_eq!(calls.get(), 1);
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(saved.chapters[0].blocks[1].takes.len(), 2);
            if pinned {
                let report = result.unwrap();
                assert_eq!(report["done"], 1);
                assert_eq!(report["skipped"], 1);
            } else {
                assert_eq!(result.unwrap_err(), present_selection_error(custom_higgs_missing()));
            }
        }
    }

    #[test]
    fn ready_custom_higgs_skips_without_authorizing_a_builtin_render() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, direct) = fixture(root.path());
        let custom = root.path().join("custom");
        fs::create_dir_all(&custom).unwrap();
        for (name, contents) in [
            ("voice.gguf", "GGUFa"),
            ("config.json", r#"{"model_type":"higgs_audio_v3"}"#),
            ("tokenizer.json", r#"{"id":"a"}"#),
            ("tokenizer_config.json", r#"{"id":"a"}"#),
            ("higgs_audio_v2_tokenizer_config.json", r#"{"id":"a"}"#),
            ("chat_template.jinja", "a"),
        ] {
            fs::write(custom.join(name), contents).unwrap();
        }
        let settings = p.models_root.join("active.json");
        fs::write(&settings, json!({"tts":"q8_0","tts_backend":"cpu","higgs_model":custom}).to_string()).unwrap();
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        project.block_mut("line").unwrap().takes[0].key = key;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let scope = checked(&p, &pid, Scope::default());
        let queued = scope.selection.as_ref().unwrap();
        assert!(queued.captured_higgs().is_some());
        assert_eq!(synth(&p, &pid, &scope, &|_| panic!()).unwrap()["skipped"], 1);
        let mut mixed = project.clone();
        mixed.chapters[0].blocks.push(Block {
            id: "other".into(), text: "Next.".into(), engine: Some(crate::engines::supertonic::ENGINE.into()),
            ..Default::default()
        });
        let mixed_ids = wanted(&mixed, &scope);
        let blocks = mixed.blocks().enumerate().collect::<Vec<_>>();
        let mixed_scope = Scope {
            selection: Some(std::sync::Arc::new(QueuedSelection::capture_scope(&p, &mixed, &blocks, &mixed_ids).unwrap())),
            ..Default::default()
        };
        let plan = planned_blocks(&p, &mixed, &mixed_ids, &mixed_scope).unwrap();
        assert_eq!(plan.iter().map(|(_, b)| b.id.as_str()).collect::<Vec<_>>(), ["other"]);
        let ids = wanted(&project, &direct);
        let forced = checked_selection(&p, &project, &ids, &direct).unwrap();
        assert_ne!(forced.captured_higgs().unwrap().tag(), "higgs:q8_0");
        fs::write(settings, r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn custom_higgs_cannot_authorize_a_builtin_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let blocks = [(0, &project.chapters[0].blocks[0])];
        let settings = p.models_root.join("active.json");
        let mut selection = json!({"tts":"q8_0","tts_backend":"cpu","higgs_model":"none"});
        fs::write(&settings, selection.to_string()).unwrap();
        let queued = QueuedSelection::capture(&p, &project, &blocks).unwrap();
        let custom = root.path().join("custom");
        fs::create_dir_all(&custom).unwrap();
        fs::write(custom.join("voice.gguf"), b"custom").unwrap();
        selection["higgs_model"] = json!(custom);
        fs::write(&settings, selection.to_string()).unwrap();
        assert_eq!(queued.verify(&p, &project, &blocks).unwrap_err(), QUEUED_MODEL_CHANGED);
        assert!(matches!(QueuedSelection::capture(&p, &project, &blocks), Err(e) if e == QUEUED_MODEL_CHANGED));
        assert!(checked_selection(&p, &project, &wanted(&project, &scope), &scope).is_err());
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn forced_approved_cloud_reassignment_keeps_other_work_eligible() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut scope) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.block_mut("line").unwrap().engine = Some("google".into());
        project.chapters[0].blocks.push(Block { id: "next".into(), text: "Hello.".into(), ..Default::default() });
        scope.ids = Some(vec!["line".into(), "next".into()]);
        let blocks: Vec<_> = project.blocks().enumerate().collect();
        let queued = std::sync::Arc::new(QueuedSelection::capture(&p, &project, &blocks).unwrap());
        scope.selection = Some(queued.clone());
        let b = project.block_mut("line").unwrap();
        b.engine = Some("fal".into());
        b.review = "approved".into();
        b.approved_take = b.active;
        let ids = wanted(&project, &scope);
        for blocks in [planned_blocks(&p, &project, &ids, &scope).unwrap(), queued.execution_blocks(&project, &scope).unwrap()] {
            assert_eq!(blocks.iter().map(|(_, b)| b.id.as_str()).collect::<Vec<_>>(), ["next"]);
        }
        project.block_mut("line").unwrap().approved_take = Some(2);
        assert_eq!(queued.execution_blocks(&project, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn forced_local_approval_checks_the_engine_before_cloud_approval_filtering() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            let b = project.block_mut("line").unwrap();
            b.review = "approved".into();
            b.approved_take = b.active;
        }).unwrap();
        let scope = checked(&p, &pid, scope);
        crate::speech::edit(&p.workspace, &pid, |project| project.settings.engine = "google".into()).unwrap();
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(synth(&p, &pid, &scope, &|_| panic!()).unwrap_err(), t!("render-model-changed"));
        assert!(crate::speech::load(&p.workspace, &pid).unwrap() == before);
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn failed_wav_staging_removes_partial_audio() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        STAGE_WAV.set(Some(|path| {
            fs::write(path, b"RIFF").unwrap();
            Err(format!("{}: partial WAV", path.display()))
        }));
        mock_render(&Rc::new(Cell::new(0)), || {});
        let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
        assert!(STAGE_WAV.take().is_none());
        assert!(error.ends_with("partial WAV") && !error.contains(&root.path().display().to_string()));
        assert_eq!(fs::read_dir(takes_dir(&p, &pid)).unwrap().count(), 0);
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &saved.chapters[0].blocks[0];
        assert_eq!(block.takes.len(), 2);
        assert_eq!(block.error.as_ref().unwrap().text, error);
    }

    #[test]
    fn staging_and_publication_errors_do_not_disclose_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let dir = takes_dir(&p, &pid);
        let target = dir.join("line-3.flac");
        for engine in ["higgs", "google"] {
            let path = dir.join("staged.flac").display().to_string();
            for name in [path.clone(), path.replace('\\', "/")] {
                let error = checked_diagnostic(&p, engine, format!("FFmpeg: {name}"));
                assert!(error.starts_with("FFmpeg: workspace"));
                assert!(!error.contains(&name));
            }
        }
        let collision = target.clone();
        AFTER_ENCODE.set(Some(Box::new(move || fs::write(collision, b"existing").unwrap())));
        mock_render(&Rc::new(Cell::new(0)), || {});
        let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
        assert!(!error.contains(&root.path().display().to_string()));
        let stored = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &stored.chapters[0].blocks[0];
        assert_eq!(block.error.as_ref().unwrap().text, error);
        assert_eq!(block.takes.len(), 2);
        assert_eq!(fs::read(target).unwrap(), b"existing");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn encoding_allows_settings_writes_but_only_publishes_matching_audio() {
        for related in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            let scope = checked(&p, &pid, scope);
            let before = crate::speech::load(&p.workspace, &pid).unwrap();
            let dir = takes_dir(&p, &pid);
            let path = dir.join("line-3.flac");
            let target = path.clone();
            let models = p.models_root.clone();
            AFTER_ENCODE.set(Some(Box::new(move || {
                assert!(!target.exists());
                let (tx, rx) = std::sync::mpsc::channel();
                let writer = std::thread::spawn(move || {
                    let (key, value) = if related { ("tts_backend", "vulkan") } else { ("asr_backend", "cpu") };
                    tx.send(crate::engines::models::set_selection(&models, key, value)).unwrap();
                });
                rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap();
                writer.join().unwrap();
            })));
            mock_render(&Rc::new(Cell::new(0)), || {});
            let result = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope));
            assert!(AFTER_ENCODE.take().is_none());
            if related {
                assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
                assert!(crate::speech::load(&p.workspace, &pid).unwrap() == before);
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
            } else {
                assert_eq!(result.unwrap(), [3]);
                assert!(fs::read(&path).unwrap().starts_with(b"fLaC"));
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn publication_rechecks_after_encoding_and_removes_unpublished_audio() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        let path = takes_dir(&p, &pid).join("line-3.flac");
        let encoded = path.clone();
        let settings = p.models_root.clone();
        BEFORE_SAVE.set(Some(Box::new(move || {
            assert!(encoded.is_file());
            change_under_publication_lock(&settings, "tts_backend", "vulkan");
        })));
        mock_render(&Rc::new(Cell::new(0)), || {});
        let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
        assert_eq!(error, QUEUED_MODEL_CHANGED);
        assert!(!path.exists());
        assert!(crate::speech::load(&p.workspace, &pid).unwrap() == before);
    }

    #[test]
    fn preflight_reconciles_a_readiness_failure() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        fs::remove_file(p.models_root.join("higgs-q8_0/q8_0.gguf")).unwrap();
        let settings = p.models_root.join("active.json");
        AFTER_READINESS.set(Some(Box::new(move || {
            fs::write(settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        })));
        let ids = wanted(&project, &scope);
        assert_eq!(preflight(&p, &project, &ids, &scope).err(), Some(("model_missing", t!("render-model-changed"))));
    }

    #[test]
    fn binding_error_and_commit_boundary_do_not_leak_or_publish() {
        let _language = crate::i18n::test_language("en");
        for conflict in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            if conflict {
                crate::speech::edit(&p.workspace, &pid, |project| {
                    let block = project.block_mut("line").unwrap();
                    block.review = "approved".into();
                    block.approved_take = block.active;
                }).unwrap();
            }
            let scope = checked(&p, &pid, scope);
            let before = crate::speech::load(&p.workspace, &pid).unwrap();
            if conflict {
                let settings = p.models_root.join("active.json");
                BEFORE_COMMIT.set(Some(Box::new(move || {
                    fs::write(settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
                })));
                mock_render(&Rc::new(Cell::new(0)), || {});
            } else {
                let path = p.models_root.join("higgs-q8_0/q8_0.gguf");
                render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| {
                    fs::remove_file(&path).unwrap();
                    Err(t!("render-higgs-model-missing", path = path.display().to_string()))
                })));
            }
            let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
            let after = crate::speech::load(&p.workspace, &pid).unwrap();
            if conflict {
                assert_eq!(error, QUEUED_MODEL_CHANGED);
                assert!(before == after);
            } else {
                assert_eq!(error, t!("render-higgs-model-missing", path = "Higgs GGUF"));
                assert_eq!(after.chapters[0].blocks[0].error.as_ref().unwrap().text, error);
            }
            assert!(!takes_dir(&p, &pid).exists());
        }
    }

    #[test]
    fn qwen_quant_conflict_before_or_during_qc_drains_next_request() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for stage in ["speech_block_done", "speech_qc"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q8_0", "cpu");
            crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
            crate::speech::edit(&p.workspace, &pid, |project| {
                project.settings.engine = qwen_tts::ENGINE.into();
                project.settings.lang = "en".into();
                project.settings.voice = Some("ryan".into());
                project.settings.qc.heuristics = crate::audio::flags::CHEAP.iter().map(|flag| flag.to_string()).collect();
                project.settings.params.seed_mode = "fixed".into();
            }).unwrap();
            let settings = p.models_root.join("active.json");
            fs::write(&settings, r#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
            let first = checked(&p, &pid, scope.clone());
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let changed = Cell::new(false);
            let error = synth(&p, &pid, &first, &|ev| {
                if ev["stage"] == stage && !changed.replace(true) {
                    fs::write(&settings, r#"{"qwen_tts_quant":"Q8_0","tts_backend":"cpu"}"#).unwrap();
                    let next = Scope { seed: Some(1), ..scope.clone() };
                    assert_eq!(try_queue(&pid, &checked(&p, &pid, next)), Some(1));
                    PREPARE.set(Some(Box::new(|| Ok(()))));
                    mock_render(&calls, || {});
                }
            }).unwrap_err();
            assert_eq!(error, t!("render-model-changed"));
            assert!(changed.get());
            assert_eq!(calls.get(), 2);
        }
    }

    #[test]
    fn unchanged_stalled_engine_marks_the_block_failed() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        render_snapshot_tests::RENDER.set(Some(Box::new(|_, _| Err(crate::jobs::ENGINE_STUCK.into()))));
        let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| panic!(), Some(&scope)).unwrap_err();
        assert_eq!(error, crate::jobs::ENGINE_STUCK);
        let after = crate::speech::load(&p.workspace, &pid).unwrap();
        let b = &after.chapters[0].blocks[0];
        assert_eq!(b.error.as_ref().unwrap().text, error);
        assert_eq!(b.takes.len(), 2);
        assert!(!takes_dir(&p, &pid).exists());
    }

    #[test]
    fn missing_installations_keep_the_download_diagnostic_without_private_paths() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        fs::remove_file(p.models_root.join("higgs-q8_0/q8_0.gguf")).unwrap();
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.settings.lang = "en".into();
        let ids = wanted(&project, &scope);
        let (code, message) = preflight(&p, &project, &ids, &scope).unwrap_err();
        assert_eq!(code, "model_missing");
        assert_ne!(message, t!("render-model-changed"));
        assert!(!message.contains(&p.models_root.display().to_string()));
        project.settings.engine = crate::engines::qwen_tts::ENGINE.into();
        let (selection, targets) = checked_order(&p, &project, &ids, &scope).unwrap();
        assert_eq!(targets.len(), 1);
        let blocks = planned_blocks(&p, &project, &ids, &scope).unwrap();
        let missing = selection.ready(&p, &project, &blocks).unwrap_err();
        assert!(missing.contains(&targets[0].key), "{missing}");
        assert!(!missing.contains(&p.models_root.display().to_string()));
    }

    #[test]
    fn backend_change_at_qc_entry_leaves_the_published_take_unranked() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.qc.heuristics = crate::audio::flags::CHEAP.iter().map(|key| key.to_string()).collect();
        }).unwrap();
        let scope = checked(&p, &pid, scope);
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        PREPARE.set(Some(Box::new(|| Ok(()))));
        let error = synth(&p, &pid, &scope, &|event| {
            assert_ne!(event["stage"], "speech_qc");
            if event["stage"] == "speech_block_done" {
                crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
            }
        }).unwrap_err();
        assert_eq!(error, t!("render-model-changed"));
        assert_eq!(calls.get(), 1);
        let project = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &project.chapters[0].blocks[0];
        assert_eq!(block.active, Some(3));
        assert!(block.takes[2].qc.is_none() && block.error.is_none());
    }

    #[test]
    fn backend_change_before_retry_is_not_a_skip_or_a_block_failure() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let scope = checked(&p, &pid, scope);
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        let mut series = BTreeMap::new();
        assert_eq!(render_series(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope), &mut series).unwrap(), [3]);
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"vulkan"}"#).unwrap();
        mock_render(&calls, || {});
        let retry = render_series(&p, &pid, "line", 1, "retry", &|_| panic!(), Some(&scope), &mut series);
        assert_eq!(retry.unwrap_err(), QUEUED_MODEL_CHANGED);
        assert!(render_snapshot_tests::RENDER.take().is_some());
        assert_eq!(calls.get(), 1);
        assert!(crate::speech::load(&p.workspace, &pid).unwrap() == before);
        assert_eq!(fs::read_dir(takes_dir(&p, &pid)).unwrap().count(), 1);
    }

    #[test]
    fn mixed_requests_check_the_whole_selection_before_each_paid_attempt() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let settings = p.models_root.join("active.json");
        for provider in ["openrouter", "fal", "runware", "google"] {
            fs::write(&settings, r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
            crate::speech::edit(&p.workspace, &pid, |project| {
                project.settings.engine = provider.into();
                project.block_mut("line").unwrap().engine = Some("higgs".into());
                let blocks = &mut project.chapters[0].blocks;
                blocks.retain(|b| b.id == "line");
                blocks.insert(0, Block {
                    id: "paid".into(), text: "Hello.".into(), ..Default::default()
                });
            }).unwrap();
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let blocks: Vec<_> = project.blocks().enumerate().collect();
            assert_eq!(project.engine_of(blocks[0].1), provider);
            assert_eq!(project.engine_of(blocks[1].1), "higgs");
            let selection = QueuedSelection::capture(&p, &project, &blocks).unwrap();
            let scope = Scope { selection: Some(std::sync::Arc::new(selection)), force: true, ..Default::default() };
            scope.selection.as_ref().unwrap().verify_dispatch(&p, &project, &scope).unwrap();
            fs::write(&settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
            cloud_order_tests::PHRASE.set(Some(Box::new(|_, _, _, _| panic!("obsolete paid phrase"))));
            let run = voice_block_in_scope(&p, &pid, "paid", 1, "synth", &|_| panic!(), Some(&scope));
            assert_eq!(run.unwrap_err(), QUEUED_MODEL_CHANGED, "{provider}");
            assert!(cloud_order_tests::PHRASE.take().is_some());
            let cloud = Scope { ids: Some(vec!["paid".into()]), ..scope };
            cloud.selection.as_ref().unwrap().verify_dispatch(&p, &project, &cloud).unwrap();
            assert!(crate::speech::load(&p.workspace, &pid).unwrap() == project);
            assert!(!takes_dir(&p, &pid).exists());
        }
    }

    #[test]
    fn fixed_engines_reject_a_tts_change_at_dequeue_but_not_an_asr_change() {
        let _language = crate::i18n::test_language("en");
        for engine in [crate::engines::supertonic::ENGINE, crate::engines::audio8::ENGINE] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, mut scope) = fixture(root.path());
            crate::speech::edit(&p.workspace, &pid, |project| {
                project.settings.engine = engine.into();
            }).unwrap();
            let project = crate::speech::load(&p.workspace, &pid).unwrap();
            let blocks: Vec<_> = project.blocks().enumerate().collect();
            scope.selection = Some(std::sync::Arc::new(QueuedSelection::capture(&p, &project, &blocks).unwrap()));
            crate::engines::models::set_selection(&p.models_root, "asr_backend", "cpu").unwrap();
            assert_eq!(planned_blocks(&p, &project, &wanted(&project, &scope), &scope).unwrap().len(), 1);
            crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
            let error = synth(&p, &pid, &scope, &|_| panic!("unexpected dispatch")).unwrap_err();
            assert_eq!(error, t!("render-model-changed"));
            assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap(), project);
            assert!(!takes_dir(&p, &pid).exists());
        }
    }

    #[test]
    fn fixed_checkpoint_checks_backend_without_blocking_settings_writes() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, _, _) = fixture(root.path());
        let path = p.models_root.join("active.json");
        for engine in [crate::engines::supertonic::ENGINE, crate::engines::audio8::ENGINE] {
            fs::write(&path, r#"{"tts_backend":"cpu"}"#).unwrap();
            let selected = RenderChoice::read(&p, engine, false).unwrap();
            selected.with_fixed_backend(&p, || {
                crate::engines::models::set_selection(&p.models_root, "asr_backend", "cpu").unwrap();
                assert_eq!(crate::engines::models::load_selection(&p.models_root)["asr_backend"], "cpu");
                assert_eq!(crate::engines::models::server_choice(&p.models_root, "tts_backend"), "cpu");
                Ok(())
            }).unwrap();
            let changed = selected.with_fixed_backend(&p, || {
                crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
                Ok(())
            });
            assert_eq!(changed.unwrap_err(), QUEUED_MODEL_CHANGED);
            let result: Result<(), String> = selected.with_fixed_backend(&p, || panic!("wrong device"));
            assert_eq!(result.unwrap_err(), QUEUED_MODEL_CHANGED);
        }
    }

    #[test]
    fn engine_change_precedes_silence_and_newly_spoken_blocks_keep_their_model() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        let blocks = &mut project.chapters[0].blocks;
        blocks[0].text = "(тихо)".into();
        blocks.push(Block { id: "hidden".into(), hidden: true, text: "Hidden.".into(), ..Default::default() });
        blocks.push(Block { id: "quiet".into(), text: "[pause 50ms]".into(), ..Default::default() });
        blocks.push(Block { id: "approved".into(), review: "approved".into(), approved_take: Some(1), ..blocks[0].clone() });
        let mut scope = Scope::default();
        let ids = wanted(&project, &scope);
        scope.selection = Some(checked_selection(&p, &project, &ids, &scope).unwrap());
        project.block_mut("hidden").unwrap().hidden = false;
        project.block_mut("quiet").unwrap().text = "Now audible.".into();
        let approved = project.block_mut("approved").unwrap();
        approved.review.clear();
        approved.approved_take = None;
        let plan = planned_blocks(&p, &project, &ids, &scope).unwrap();
        assert_eq!(plan.len(), 4);
        project.block_mut("line").unwrap().engine = Some(crate::engines::models::DRAMA_TTS.into());
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
    }

    #[test]
    fn deferred_higgs_guards_paid_dispatch_without_requiring_offline_weights() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, _) = fixture(root.path());
        crate::engines::models::set_selection(&p.models_root, "tts", "q6_k").unwrap();
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.settings.continuation = true;
        project.settings.lang = "en".into();
        project.settings.engine = "google".into();
        project.settings.cloud_voice = "Kore".into();
        project.block_mut("line").unwrap().engine = Some("higgs".into());
        project.chapters[0].blocks.insert(0, Block {
            id: "paid".into(), text: "First.".into(), ..Default::default()
        });
        let key = block_key(&p, &project, &project.chapters[0].blocks[1]).unwrap();
        project.block_mut("line").unwrap().takes[0].key = key;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let candidates: Vec<_> = project.blocks().enumerate().collect();
        let selection = QueuedSelection::capture(&p, &project, &candidates).unwrap();
        let mut scope = Scope { selection: Some(std::sync::Arc::new(selection)), ..Default::default() };
        let blocks = plan_candidates(&p, &project, &candidates, &scope).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].1.id, "paid");
        let plan = scope.execution_plan(&project, &candidates, &blocks);
        assert_eq!(plan.len(), 2);
        assert!(scope.deferred.contains("line"));
        send_checked_batch(&p, &pid, &scope, || Ok(())).unwrap();
        crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
        let error = send_checked_batch(&p, &pid, &scope, || panic!("paid dispatch")).unwrap_err();
        assert_eq!(error, QUEUED_MODEL_CHANGED);
        assert!(!takes_dir(&p, &pid).exists());
        assert!(!p.workspace.join(&pid).join("cloud").exists());
    }

    #[test]
    fn restored_requested_quant_supersedes_the_offline_readiness_tag_at_dequeue() {
        let _language = crate::i18n::test_language("en");
        for continuation in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            crate::engines::models::set_selection(&p.models_root, "tts", "q6_k").unwrap();
            let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
            project.settings.continuation = continuation;
            let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
            project.block_mut("line").unwrap().takes[0].key = key;
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let scope = checked(&p, &pid, Scope::default());
            let queued = scope.selection.as_ref().unwrap();
            assert_eq!(queued.higgs_readiness_tag(&p), Some("higgs:q8_0"));
            let dir = p.models_root.join("higgs-q6_k");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("q6_k.gguf"), b"marker").unwrap();
            assert_eq!(queued.higgs_readiness_tag(&p), None);
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = synth(&p, &pid, &scope, &|_| {}).unwrap();
            assert_eq!(result["done"], 1);
            assert_eq!(result["skipped"], 0);
            assert_eq!(calls.get(), 1);
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(saved.chapters[0].blocks[0].takes[2].engine, "higgs:q6_k");
        }
    }

    #[test]
    fn losing_the_queued_quant_does_not_turn_a_different_take_into_a_skip() {
        let _language = crate::i18n::test_language("en");
        for mixed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = fixture(root.path());
            let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
            project.settings.continuation = false;
            project.settings.lang = "en".into();
            project.settings.auto_stress = false;
            if mixed {
                project.settings.engine = "google".into();
                project.settings.cloud_voice = "Kore".into();
                project.block_mut("line").unwrap().engine = Some("higgs".into());
                project.chapters[0].blocks.push(Block {
                    id: "paid".into(), text: "Hello.".into(), ..Default::default()
                });
            }
            let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
            project.block_mut("line").unwrap().takes[0].key = key;
            crate::speech::save(&p.workspace, &pid, &project).unwrap();
            let dir = p.models_root.join("higgs-q6_k");
            fs::create_dir_all(&dir).unwrap();
            let weights = dir.join("q6_k.gguf");
            fs::write(&weights, b"marker").unwrap();
            crate::engines::models::set_selection(&p.models_root, "tts", "q6_k").unwrap();
            let blocks: Vec<_> = project.blocks().enumerate().collect();
            let selection = QueuedSelection::capture(&p, &project, &blocks).unwrap();
            selection.ready(&p, &project, &blocks).unwrap();
            let scope = Scope { selection: Some(std::sync::Arc::new(selection)), ..Default::default() };
            let ids = wanted(&project, &scope);
            assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap().len(), blocks.len());
            fs::remove_file(weights).unwrap();
            assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap().len(), blocks.len());
            if !mixed {
                PREPARE.set(Some(Box::new(|| Ok(()))));
            }
            cloud_order_tests::PREFETCH.set(Some(Box::new(|_, _, _, _| panic!("paid dispatch"))));
            let error = synth(&p, &pid, &scope, &|_| {}).unwrap_err();
            assert!(error.contains(&t!("render-higgs-model-missing", path = "Higgs GGUF")), "{error}");
            assert!(cloud_order_tests::PREFETCH.take().is_some());
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(saved.chapters[0].blocks[0].takes, project.chapters[0].blocks[0].takes);
            assert!(!takes_dir(&p, &pid).exists());
            assert!(!p.workspace.join(&pid).join("cloud").exists());
        }
    }

    #[test]
    fn offline_requested_higgs_quant_only_uses_discovery_for_existing_takes() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        for continuation in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, direct) = fixture(root.path());
            crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
            fs::write(p.models_root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#).unwrap();
            let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
            book.settings.lang = "en".into();
            book.settings.continuation = continuation;
            book.chapters[0].blocks.push(Block {
                id: "other".into(), text: "Hello.".into(), engine: Some(qwen_tts::ENGINE.into()),
                voice: Some("ryan".into()), ..Default::default()
            });
            let key = block_key(&p, &book, &book.chapters[0].blocks[0]).unwrap();
            book.block_mut("line").unwrap().takes[0].key = key;
            crate::speech::save(&p.workspace, &pid, &book).unwrap();
            let scope = checked(&p, &pid, Scope::default());
            let queued = scope.selection.as_ref().unwrap();
            assert_eq!(queued.blocks["line"].tag.as_deref(), Some("higgs:q6_k"));
            assert_eq!(queued.higgs_readiness_tag(&p), Some("higgs:q8_0"));
            let error = checked_selection(&p, &book, &wanted(&book, &direct), &direct).unwrap_err();
            assert_eq!(error.0, "model_missing");
            assert_ne!(error.1, t!("render-model-changed"));
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let calls = Rc::new(Cell::new(0));
            mock_render(&calls, || {});
            let result = synth(&p, &pid, &scope, &|_| {}).unwrap();
            assert_eq!(result["done"], 1);
            assert_eq!(result["skipped"], 1);
            assert_eq!(calls.get(), 1);
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(saved.chapters[0].blocks[0].takes, book.chapters[0].blocks[0].takes);
            assert_eq!(saved.chapters[0].blocks[1].takes.len(), 1);
            crate::engines::models::set_selection(&p.models_root, "tts", "q8_0").unwrap();
            assert_eq!(planned_blocks(&p, &book, &wanted(&book, &scope), &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
        }
    }

    #[test]
    fn offline_ready_take_keeps_backend_identity_but_stale_text_needs_installation() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut scope) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        let key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        project.block_mut("line").unwrap().takes[0].key = key;
        fs::remove_file(p.models_root.join("higgs-q8_0/q8_0.gguf")).unwrap();
        scope.force = false;
        let ids = wanted(&project, &scope);
        scope.selection = Some(checked_selection(&p, &project, &ids, &scope).unwrap());
        assert!(planned_blocks(&p, &project, &ids, &scope).unwrap().is_empty());
        let path = p.models_root.join("active.json");
        fs::write(&path, r#"{"tts":"q8_0","tts_backend":"vulkan"}"#).unwrap();
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
        fs::write(&path, r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        project.block_mut("line").unwrap().text = "Updated.".into();
        let planned = planned_blocks(&p, &project, &ids, &scope).unwrap();
        assert_eq!(planned.len(), 1);
        let error = scope.selection.as_ref().unwrap().ready(&p, &project, &planned).unwrap_err();
        assert_eq!(error, t!("render-higgs-model-missing", path = "Higgs GGUF"));
        fs::write(p.models_root.join("higgs-q8_0/q8_0.gguf"), b"installed").unwrap();
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap().len(), 1);
        crate::speech::edit(&p.workspace, &pid, |stored| *stored = project).unwrap();
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        assert_eq!(voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope)).unwrap(), [3]);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn direction_edit_does_not_hide_a_backend_change_at_dispatch() {
        let _language = crate::i18n::test_language("en");
        for key in ["asr_backend", "tts_backend"] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, scope) = fixture(root.path());
            let scope = checked(&p, &pid, scope);
            let mut expected = crate::speech::load(&p.workspace, &pid).unwrap();
            expected.block_mut("line").unwrap().direction = "quiet".into();
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let result = synth(&p, &pid, &scope, &|event| {
                assert_eq!(event["stage"], "speech_synth");
                crate::speech::edit(&p.workspace, &pid, |book| {
                    book.block_mut("line").unwrap().direction = "quiet".into();
                }).unwrap();
                crate::engines::models::set_selection(&p.models_root, key, "vulkan").unwrap();
            });
            if key == "tts_backend" {
                assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            } else {
                assert_eq!(result.unwrap()["skipped"], 1);
            }
            assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap(), expected);
            assert!(!takes_dir(&p, &pid).exists());
        }
    }

    #[test]
    fn qwen_talker_switch_after_progress_is_not_a_manual_skip() {
        use crate::engines::qwen_tts;
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
        crate::speech::edit(&p.workspace, &pid, |book| {
            book.settings.engine = qwen_tts::ENGINE.into();
            book.settings.lang = "en".into();
            book.settings.one_voice = false;
            book.block_mut("line").unwrap().voice = Some("ryan".into());
        }).unwrap();
        let scope = checked(&p, &pid, scope);
        let before = crate::speech::load(&p.workspace, &pid).unwrap();
        for (voice, setting) in [
            ("aiden", None),
            ("LibraryVoice", None),
            ("aiden", Some(("tts_backend", "vulkan"))),
            ("aiden", Some(("qwen_tts_quant", "Q8_0"))),
        ] {
            fs::write(p.models_root.join("active.json"), r#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
            crate::speech::save(&p.workspace, &pid, &before).unwrap();
            PREPARE.set(Some(Box::new(|| Ok(()))));
            let changed = Cell::new(false);
            let result = synth(&p, &pid, &scope, &|event| {
                assert_eq!(event["stage"], "speech_synth");
                assert!(!changed.replace(true));
                crate::speech::edit(&p.workspace, &pid, |book| {
                    book.block_mut("line").unwrap().voice = Some(voice.into());
                }).unwrap();
                if let Some((key, value)) = setting {
                    crate::engines::models::set_selection(&p.models_root, key, value).unwrap();
                }
            });
            assert!(changed.get());
            if voice == "aiden" && setting.is_none() {
                assert_eq!(result.unwrap()["skipped"], 1);
            } else {
                assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            }
            let saved = crate::speech::load(&p.workspace, &pid).unwrap();
            let mut expected = before.clone();
            expected.block_mut("line").unwrap().voice = Some(voice.into());
            assert_eq!(saved, expected);
            assert!(!takes_dir(&p, &pid).exists());
        }
    }

    #[test]
    fn qwen_uses_its_own_quant_and_the_server_side_talker() {
        let _language = crate::i18n::test_language("en");
        use crate::engines::qwen_tts;
        let root = tempfile::tempdir().unwrap();
        let (p, pid, scope) = fixture(root.path());
        let dir = qwen_tts::dir(&p.models_root);
        crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q8_0", "cpu");
        let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.settings.engine = qwen_tts::ENGINE.into();
            project.settings.lang = "en".into();
            project.settings.voice = Some("ryan".into());
        }).unwrap();
        let settings = p.models_root.join("active.json");
        fs::write(&settings, r#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
        let scope = checked(&p, &pid, scope);
        let mut public = serde_json::to_value(&scope).unwrap();
        let render = |scope: &Scope| crate::engines::with_prepared(&p.repo_root, &p.models_root, &plan, || {
            voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(scope))
        });
        for path in [dir.join(qwen_tts::LIBRARY), qwen_tts::talker(&p.models_root, "Q4_K_M", false).unwrap()] {
            render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| {
                Err(t!("render-qwen-load-failed", error = format!("{}: wrong checkpoint type", path.display())))
            })));
            let error = render(&scope).unwrap_err();
            assert!(!error.contains(&root.path().display().to_string()));
            assert!(error.contains("wrong checkpoint type"));
            let stored = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(stored.chapters[0].blocks[0].error.as_ref().unwrap().text, error);
            crate::speech::edit(&p.workspace, &pid, |book| book.block_mut("line").unwrap().error = None).unwrap();
        }
        assert!(public.get("selection").is_none());
        public["selection"] = json!({"blocks":{"line":"fake"}});
        assert!(serde_json::from_value::<Scope>(public).unwrap().selection.is_none());
        fs::write(&settings, r#"{"qwen_tts_quant":"Q8_0","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(synth(&p, &pid, &scope, &|_| panic!()).unwrap_err(), t!("render-model-changed"));
        assert!(!takes_dir(&p, &pid).exists());

        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        let ready_key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        project.block_mut("line").unwrap().takes[0].key = ready_key;
        let scope = Scope { force: false, ..scope };
        let ids = wanted(&project, &scope);
        fs::write(&settings, r#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
        let candidates = synthesis_candidates(&p, &project, &ids, &scope).unwrap();
        assert_eq!(plan_candidates(&p, &project, &candidates, &scope).unwrap().len(), 1);
        fs::write(&settings, r#"{"qwen_tts_quant":"Q8_0","tts_backend":"cpu"}"#).unwrap();
        let pinned = scope_keys(&p, &project, &candidates, &scope).unwrap();
        assert_ne!(pinned["line"], project.chapters[0].blocks[0].takes[0].key);
        fs::write(&settings, r#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(pinned["line"], block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap());
        fs::write(&settings, r#"{"qwen_tts_quant":"Q8_0","tts_backend":"cpu"}"#).unwrap();
        let unchecked = Scope { selection: None, ..scope.clone() };
        assert!(plan_candidates(&p, &project, &candidates, &unchecked).unwrap().is_empty());
        assert_eq!(plan_candidates(&p, &project, &candidates, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);
        fs::write(&settings, r#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
        project.settings.voice = Some("aiden".into());
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap().len(), 1);
        crate::speech::edit(&p.workspace, &pid, |stored| *stored = project.clone()).unwrap();
        for id in [qwen_tts::ENGINE, qwen_tts::ENGINE_STRESS] {
            render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| {
                let detail = format!("{id}: server configuration does not match Q4_K_M (expected /private/a, got /private/b); reload the voice and retry");
                Err(t!("render-qwen-load-failed", error = detail))
            })));
            let error = render(&scope).unwrap_err();
            assert_eq!(error, QUEUED_MODEL_CHANGED);
            assert!(crate::speech::load(&p.workspace, &pid).unwrap() == project);
        }
        let calls = Rc::new(Cell::new(0));
        mock_render(&calls, || {});
        assert_eq!(render(&scope).unwrap(), [3]);
        assert_eq!(calls.get(), 1);
        project.settings.voice = Some("LibraryVoice".into());
        assert_eq!(planned_blocks(&p, &project, &ids, &scope).unwrap_err(), QUEUED_MODEL_CHANGED);

        project.settings.voice = Some("ryan".into());
        project.chapters[0].blocks.push(Block {
            id: "second".into(), voice: Some("aiden".into()), text: "Hello.".into(), ..Default::default()
        });
        let blocks = project.blocks().enumerate().collect::<Vec<_>>();
        let mut queued = QueuedSelection::capture(&p, &project, &blocks).unwrap();
        let ready = |selection: &QueuedSelection| crate::engines::with_prepared(&p.repo_root, &p.models_root, &plan, || {
            selection.ready(&p, &project, &blocks)
        });
        ready(&queued).unwrap();
        fs::write(&settings, r#"{"qwen_tts_quant":"Q8_0","tts_backend":"cpu"}"#).unwrap();
        let preset = Some("aiden".to_string());
        let other = crate::app::SynthesisPlan::targets(&p.repo_root, &p.models_root, &["qwen-custom:Q8_0".into()]).unwrap();
        let transient = crate::engines::with_prepared(&p.repo_root, &p.models_root, &other[0], || {
            tts_host::RenderSnapshot::capture(&p.models_root, qwen_tts::ENGINE, preset.clone())
        }).unwrap().unwrap();
        queued.snapshots.insert((qwen_tts::ENGINE.into(), preset), std::sync::OnceLock::from((p.models_root.clone(), transient)));
        fs::write(&settings, r#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(ready(&queued).unwrap_err(), QUEUED_MODEL_CHANGED);
    }
}

#[cfg(test)]
mod render_snapshot_tests {
    use super::*;
    use std::{cell::Cell, fs};

    type Render = Box<dyn FnOnce(&tts_host::RenderSnapshot, u32) -> Result<(Vec<f32>, Value, Take), String>>;
    thread_local! {
        pub(super) static RENDER: Cell<Option<Render>> = const { Cell::new(None) };
    }

    #[test]
    fn commit_rechecks_quant_and_weights_before_writing_a_take() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            repo_root: root.path().into(), models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"), workspace: root.path().join("workspace"),
        };
        let weights = |quant: &str| p.models_root.join(format!("higgs-{quant}/{quant}.gguf"));
        for quant in ["q8_0", "q6_k"] {
            let path = weights(quant);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"marker").unwrap();
        }
        let settings = p.models_root.join("active.json");
        fs::write(&settings, r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.engine = "higgs".into();
        let block = &project.chapters[0].blocks[0];
        let id = block.id.clone();
        let old_key = block_key(&p, &project, block).unwrap();
        let dir = takes_dir(&p, &pid);
        let original = dir.join("original.flac");
        write_flac(&[0.1; 4800], &original).unwrap();
        let bytes = fs::read(&original).unwrap();
        assert!(bytes.starts_with(b"fLaC"));
        let block = project.block_mut(&id).unwrap();
        block.takes.push(Take {
            n: 7, file: "original.flac".into(), key: old_key.clone(), engine: "higgs:q8_0".into(),
            text: block.text.clone(), bytes: bytes.len() as u64, ..Default::default()
        });
        block.active = Some(7);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let reopen = || crate::speech::load(&p.workspace, &pid).unwrap();
        let previous = serde_json::to_value(&reopen().chapters[0].blocks[0].takes[0]).unwrap();
        let scope = Scope { ids: Some(vec![id.clone()]), force: true, ..Default::default() };
        let done = Cell::new(0);
        let progress = |event: Value| {
            assert_eq!(event["stage"], "speech_block_done");
            done.set(done.get() + 1);
        };
        for step in 0..3 {
            let settings = settings.clone();
            let selected = weights("q6_k");
            if step == 2 {
                fs::write(&selected, b"restored").unwrap();
            }
            RENDER.set(Some(Box::new(move |snapshot, n| {
                assert_eq!(n, 8);
                let engine = snapshot.tag();
                assert_eq!(engine, if step == 0 { "higgs:q8_0" } else { "higgs:q6_k" });
                match step {
                    0 => fs::write(settings, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap(),
                    1 => fs::remove_file(selected).unwrap(),
                    _ => {}
                }
                Ok((vec![0.2; 4800], Value::Null, Take { engine, n, text: "Hello.".into(), ..Default::default() }))
            })));
            let result = if step == 0 {
                voice_block(&p, &pid, &id, 1, "synth", &progress)
            } else {
                voice_block_in_scope(&p, &pid, &id, 1, "synth", &progress, Some(&scope))
            };
            assert!(RENDER.take().is_none());
            let book = reopen();
            let block = &book.chapters[0].blocks[0];
            assert_eq!(serde_json::to_value(&block.takes[0]).unwrap(), previous);
            assert_eq!(fs::read(&original).unwrap(), bytes);
            let files: Vec<_> = fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()).collect();
            if step < 2 {
                assert!(result.is_err());
                assert_eq!(done.get(), 0);
                assert_eq!(block.active, Some(7));
                assert_eq!(block.takes.len(), 1);
                assert_eq!(files, [original.clone()]);
            } else {
                assert_eq!(result.unwrap(), [8]);
                assert_eq!(done.get(), 1);
                assert_eq!(block.active, Some(8));
                assert_eq!(block.takes.len(), 2);
                let take = &block.takes[1];
                assert_eq!(take.engine, "higgs:q6_k");
                assert_ne!(take.key, old_key);
                assert_eq!(take.key, block_key(&p, &book, block).unwrap());
                assert_eq!(files.len(), 2);
                assert_eq!(take.file, format!("{id}-8.flac"));
                let rendered = fs::read(dir.join(&take.file)).unwrap();
                assert!(rendered.starts_with(b"fLaC"));
                assert_eq!(take.bytes, rendered.len() as u64);
                assert!(block.error.is_none());
            }
        }
    }
}

#[cfg(test)]
mod render_identity_tests {
    use super::*;
    use std::{cell::Cell, fs, rc::Rc};

    fn legacy_fixture(root: &Path) -> (SpeechPaths, String, String, String) {
        let p = SpeechPaths {
            repo_root: root.into(), models_root: root.join("models"),
            voices_dir: root.join("voices"), workspace: root.join("workspace"),
        };
        fs::create_dir_all(p.models_root.join("higgs-q8_0")).unwrap();
        fs::write(p.models_root.join("higgs-q8_0/q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.engine = "higgs".into();
        project.settings.auto_stress = false;
        project.settings.qc.heuristics = vec!["clipping".into()];
        project.settings.qc.asr_check = false;
        project.settings.qc.similarity = false;
        project.settings.qc.takes = 1;
        project.chapters[0].blocks[0].id = "line".into();
        let compiled = crate::text::pron_dict::compiled_with_global(&p.repo_root, &project.dictionary).unwrap();
        let block = &project.chapters[0].blocks[0];
        let voice = project.voice_of(block);
        let opts = prep_opts(&p, &project, project.lang_of(block), project.engine_of(block),
            voice.as_deref(), &[], sp::stress_applies(&project, block, &block.text));
        let fingerprint = preparation::fingerprint_compiled(&block.text, &opts, None, &compiled);
        let engine = engine_tag(&p, &project, project.engine_of(block));
        let v1 = sp::indexed_key_v1(&project, block, "base", &engine, ref_limit(&p.models_root), &fingerprint, None);
        let params = project.params_of(block).clone();
        let block = &mut project.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(Take {
            n: 1, file: "legacy.flac".into(), key: v1.clone(), text: block.text.clone(), engine,
            temperature: params.temperature, top_k: params.top_k, top_p: params.top_p,
            max_tokens: params.max_tokens, duration: 0.5, ..Default::default()
        });
        let identity = block_identity(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        assert_eq!(identity.legacy.as_deref(), Some(v1.as_str()));
        assert_ne!(identity.render, v1);
        let modern = identity.render;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        write_flac(&[0.1; 4800], &takes_dir(&p, &pid).join("legacy.flac")).unwrap();
        (p, pid, v1, modern)
    }

    fn mock_identity_render(calls: &Rc<Cell<u32>>) {
        let calls = calls.clone();
        render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, n| {
            calls.set(calls.get() + 1);
            assert_eq!(snapshot.tag(), "higgs:q8_0");
            Ok((vec![0.2; 4800], Value::Null, Take {
                engine: snapshot.tag(), n, text: "Hello.".into(), duration: 0.2, ..Default::default()
            }))
        })));
    }

    #[test]
    fn render_identity_forced_series_keeps_v1_and_checks_modern_takes() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid, v1, modern) = legacy_fixture(root.path());
        let loaded = crate::speech::load(&p.workspace, &pid).unwrap();
        let before_v1 = serde_json::to_value(&loaded.chapters[0].blocks[0].takes[0]).unwrap();
        let identity = block_identity(&p, &loaded, &loaded.chapters[0].blocks[0]).unwrap();
        assert_eq!(identity.render, modern);
        assert_eq!(identity.legacy.as_deref(), Some(v1.as_str()));
        assert_eq!(identity.selected(), v1);
        assert_eq!(block_key(&p, &loaded, &loaded.chapters[0].blocks[0]).unwrap(), v1);
        assert_eq!(keys_cached(&p, &loaded)["line"], v1);
        assert_eq!(sp::status_for(&loaded, &loaded.chapters[0].blocks[0], &v1), "ready");

        let calls = Rc::new(Cell::new(0));
        let counter = calls.clone();
        render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| {
            counter.set(counter.get() + 1);
            panic!("a compatible v1 take must not render without force");
        })));
        let no_force = Scope { ids: Some(vec!["line".into()]), force: false, ..Default::default() };
        let made = render_series(&p, &pid, "line", 2, "multitake", &|_| {}, Some(&no_force), &mut BTreeMap::new()).unwrap();
        assert!(made.is_empty());
        assert_eq!(calls.get(), 0);
        assert!(render_snapshot_tests::RENDER.take().is_some());

        crate::speech::edit(&p.workspace, &pid, |project| {
            let block = project.block_mut("line").unwrap();
            block.review = "approved".into();
            block.approved_take = Some(1);
        }).unwrap();
        mock_identity_render(&calls);
        let progress = |event: Value| {
            if event["stage"] == "speech_block_done" {
                mock_identity_render(&calls);
            }
        };
        let force = Scope { ids: Some(vec!["line".into()]), force: true, ..Default::default() };
        let mut series = BTreeMap::new();
        let made = render_series(&p, &pid, "line", 2, "multitake", &progress, Some(&force), &mut series).unwrap();
        assert_eq!(made, [2, 3]);
        assert_eq!(calls.get(), 2);
        assert!(render_snapshot_tests::RENDER.take().is_some());
        assert_eq!(series["line"].key, modern);

        for n in made {
            let loaded = load_for_checks(&p, &pid).unwrap();
            let mut one = BTreeMap::from([("line".into(), vec![n])]);
            assert!(check_series(&p, &pid, &loaded, &mut one, &|_| {}, Some(&mut series), &force).unwrap().is_empty());
        }

        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &saved.chapters[0].blocks[0];
        assert!(series["line"].current(block, &modern));
        assert_eq!((block.active, block.review.as_str(), block.approved_take), (Some(1), "approved", Some(1)));
        assert_eq!(serde_json::to_value(&block.takes[0]).unwrap(), before_v1);
        assert_eq!(block.takes[0].key, v1);
        for n in [2, 3] {
            let take = block.takes.iter().find(|take| take.n == n).unwrap();
            assert_eq!(take.key, modern);
            assert!(take.qc.as_ref().is_some_and(crate::audio::qc::Check::ok), "take {n} has no passed QC");
        }
        assert_eq!(fs::read_dir(takes_dir(&p, &pid)).unwrap().count(), 3);
        assert_eq!(block_key(&p, &saved, block).unwrap(), v1);
        assert_eq!(keys_cached(&p, &saved)["line"], v1);
    }

    #[test]
    fn render_identity_cancelled_or_model_changed_attempt_leaves_legacy_v1_untouched() {
        let _language = crate::i18n::test_language("en");
        for conflict in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _, _) = legacy_fixture(root.path());
            let before = crate::speech::load(&p.workspace, &pid).unwrap();
            render_snapshot_tests::RENDER.set(Some(Box::new(move |_, _| {
                if conflict {
                    Err(t!("render-model-changed"))
                } else {
                    Err(crate::jobs::CANCELLED.into())
                }
            })));
            let scope = Scope { ids: Some(vec!["line".into()]), force: true, ..Default::default() };
            let error = voice_block_in_scope(&p, &pid, "line", 1, "synth", &|_| {}, Some(&scope)).unwrap_err();
            assert_eq!(error, if conflict { t!("render-model-changed") } else { crate::jobs::CANCELLED.to_string() });
            assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap(), before);
            assert_eq!(fs::read_dir(takes_dir(&p, &pid)).unwrap().count(), 1);
        }
    }
}
