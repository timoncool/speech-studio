//! ASR launch specifications and construction. Settings and preparation belong to the caller.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use dub_asr::acpp::Language;

use crate::engines::acpp;
use super::library_retry;
use crate::app::component_sessions::JobSnapshot;
use crate::engines::tcpp_asr;

#[cfg(test)]
mod device_tests;

#[derive(Debug, serde::Serialize)]
pub(crate) struct TcppRoute {
    route_id: String,
    #[serde(rename = "plannedTargetId")]
    target: Option<String>,
    reason_code: &'static str,
}

impl TcppRoute {
    fn new(task: &str, model: &str, build: tcpp_asr::Build) -> Self {
        let row = serde_json::json!({"engine":"transcribe.cpp","family":model,"model":model,
            "task":task,"mode":acpp_server::Mode::Offline,"planned_backend":build.dir()});
        Self { route_id: super::profiles::route_id(&row), target: None, reason_code: "unverified_route" }
    }

    fn check(&self, snapshot: &JobSnapshot, task: &str, build: tcpp_asr::Build) -> Result<(), String> {
        tracing::debug!(route = %serde_json::json!(self), "transcribe.cpp placement");
        let binding = snapshot.audio_stage_binding(super::models::audio_stage(task)).map_err(|e| e.to_string())?;
        let saved = &binding[1];
        if !saved.is_null() && saved["backend"] != binding[0] {
            return Err("selection_changed".into());
        }
        let explicit = saved["indexed"] == true || matches!(saved["backend"].as_str(), Some("gpu" | "vulkan"));
        if snapshot.audio_assignment(&self.route_id).map_err(|e| e.to_string())?.is_some()
            || explicit || (binding[0] == "cpu" && build != tcpp_asr::Build::Cpu)
        {
            return Err(format!("{task}: {}", self.reason_code));
        }
        Ok(())
    }
}

pub(crate) struct HelperPlan {
    pub(crate) build: tcpp_asr::Build,
    root: PathBuf,
    language_inputs: Option<(PathBuf, PathBuf)>,
    _snapshot: JobSnapshot,
}

fn helper_request<T>(
    check: impl Fn() -> Result<(), String>, request: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    check()?;
    let result = request();
    check()?;
    result
}

impl HelperPlan {
    pub(crate) fn missing_vad(&self) -> Vec<String> {
        dub_asr::vad::missing(&self.root, self.build)
    }

    pub(crate) fn new(root: &Path, task: &str, helper: &dub_asr::tcpp::Helper) -> Result<Self, String> {
        let snapshot = acpp::audio_snapshot(root.parent().ok_or("transcribe: missing studio root")?)?;
        Self::pinned(root, task, helper, snapshot)
    }

    pub(crate) fn pinned(root: &Path, task: &str, helper: &dub_asr::tcpp::Helper, snapshot: JobSnapshot) -> Result<Self, String> {
        let build = super::models::helper_build(root, task);
        TcppRoute::new(task, helper.id, build).check(&snapshot, task, build)?;
        if helper.id == dub_tcpp::LANGID.id {
            let inputs = tcpp_asr::inputs(&snapshot, root, build, None)?;
            return Ok(Self { root: root.into(), build, language_inputs: Some(inputs), _snapshot: snapshot });
        }
        let root = {
            let engine = match acpp::selected(&snapshot, build.dir())? {
                Some(lease) => {
                    let path = lease.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
                        .map_err(|e| e.to_string())?;
                    if let Some(ggml) = dub_tcpp::OWN_GGML {
                        lease.lookup(&format!("models/{}/{ggml}", build.dir())).map_err(|e| e.to_string())?;
                    }
                    lease.confirm(lease.generation(), false).map_err(|e| e.to_string())?;
                    path.parent().and_then(Path::parent).ok_or("invalid_layout")?.to_owned()
                }
                None => root.to_owned(),
            };
            let weights = match acpp::selected(&snapshot, helper.id)? {
                Some(lease) => lease.lookup(&format!("models/{}/{}", helper.dir, helper.file)).map_err(|e| e.to_string())?,
                None => dub_tcpp::helper_path(root, helper),
            };
            if weights != dub_tcpp::helper_path(&engine, helper) {
                return Err("transcribe: separate VAD and engine generations".into());
            }
            engine
        };
        Ok(Self { root, build, language_inputs: None, _snapshot: snapshot })
    }

    pub(crate) fn probabilities(&self, samples: &[f32]) -> Result<Vec<f32>, String> {
        helper_request(crate::jobs::check_cancelled, || {
            if self.language_inputs.is_some() {
                return Err("VAD requires a VAD plan".into());
            }
            let probs = dub_asr::vad::probabilities(&self.root, self.build, samples)?;
            dub_asr::vad::validate_frames(&probs, samples.len())?;
            Ok(probs)
        })
    }

    pub(crate) fn detect(&self, pcm: &[f32], allowed: &[&str]) -> Result<dub_tcpp::LangGuess, String> {
        helper_request(crate::jobs::check_cancelled, || {
            let head = acpp_server::language::language_head(pcm, acpp_server::language::LANGUAGE_ID_MIN_SAMPLES)
                .map_err(|e| e.to_string())?;
            let (engine, weights) = self.language_inputs.as_ref().ok_or("language detection requires a language plan")?;
            let guess = dub_tcpp::detect_language(engine, weights, head, allowed)?;
            acpp_server::language::validate_ranking(&guess.ranked).map_err(|e| e.to_string())?;
            if !allowed.is_empty() && guess.ranked.iter().any(|(code, _)| !allowed.contains(&code.as_str())) {
                return Err("language id returned a language outside the requested set".into());
            }
            Ok(guess)
        })
    }
}

#[derive(Debug, Clone)]
pub enum AsrChoice {
    /// A GGUF model run by transcribe.cpp on the GPU.
    Ggml { models_root: PathBuf, build: crate::engines::tcpp_asr::Build, model: &'static crate::engines::tcpp_asr::Model },
    /// CrisperWhisper 2.0 turbo in the studio's audiocpp_server on the build of the recognition device (`choice`, see
    /// `acpp::build_for`); the language of «auto» is heard by VoxLingua107 on the transcribe.cpp build of that device.
    CrisperWhisper { repo_root: PathBuf, models_root: PathBuf, choice: &'static str, build: crate::engines::tcpp_asr::Build },
    /// Server ASR uses the original GGUF. Only language detection uses `build`.
    Server { repo_root: PathBuf, models_root: PathBuf, choice: &'static str, build: crate::engines::tcpp_asr::Build, model: &'static crate::engines::tcpp_asr::Model },
}

/// What the window names as the device of a server build.
fn server_device(choice: &str) -> &'static str {
    match crate::engines::acpp::build_for(choice) {
        Ok(acpp_server::asset::Build::Cuda13 | acpp_server::asset::Build::Cuda12) => "CUDA",
        Ok(acpp_server::asset::Build::Vulkan) => "Vulkan",
        Ok(acpp_server::asset::Build::Cpu) => "CPU",
        Ok(acpp_server::asset::Build::Metal) => "Metal",
        Err(_) => "CUDA",
    }
}

impl AsrChoice {
    pub(crate) fn live_choice(&self, selection: &serde_json::Value, snapshot: &JobSnapshot,
        auto: bool) -> Result<Self, String> {
        let mut next = self.clone();
        let language = super::models::tcpp_stage(selection, "langid_backend");
        match &mut next {
            Self::Ggml { .. } => return Err("unsupported_model".into()),
            Self::Server { model, .. } if !acpp::SERVER_ASR.contains(&model.id) =>
                return Err("unsupported_model".into()),
            Self::CrisperWhisper { choice, build, .. } | Self::Server { choice, build, .. } => {
                *choice = super::models::backend(selection, "asr_backend");
                *build = language;
            }
        }
        if auto && !matches!(&next, Self::Server { model, .. }
            if !dub_asr::tcpp::told_the_language(model)) {
            TcppRoute::new("langid", "langid", language).check(snapshot, "langid", language)?;
        }
        Ok(next)
    }

    pub(crate) fn for_profile(repo: &Path, root: &Path, selection: &super::profiles::ProfileSelection, lang: &str)
        -> Result<Self, String>
    {
        let row = selection.checked(None)?;
        if row["task"] != "asr" || row["mode"] != serde_json::json!(acpp_server::Mode::Offline) {
            return Err("unsupported_mode".into());
        }
        let id = row["model"].as_str().ok_or("model_missing")?;
        let choice = super::models::server_choice(root, "asr_backend");
        let build = super::models::tcpp_stage(&super::models::load_selection(root), "langid_backend");
        let spec = if id == acpp::CRISPERWHISPER {
            Self::CrisperWhisper { repo_root:repo.into(), models_root:root.into(), choice, build }
        } else {
            let model = tcpp_asr::model(id).filter(|m| acpp::SERVER_ASR.contains(&m.id)).ok_or("unsupported_model")?;
            Self::Server { repo_root:repo.into(), models_root:root.into(), choice, build, model }
        };
        if !spec.knows(lang) {
            return Err(t!("listen-gguf-lang", engine = id.to_string(), lang = lang.to_string()));
        }
        if row["planned_backend"] != acpp::backend_key(acpp::build_for(choice)?.backend()) {
            return Err("backend_conflict".into());
        }
        Ok(spec)
    }

    /// Строка для лога `[models]` — видно, каким движком реально пойдёт транскрипция.
    /// ВАЖНО: участвует в param_hash ASR-стадии (analyze.rs) — только СТАБИЛЬНЫЕ токены (вариант
    /// каталога, не абсолютный путь), иначе кэш/чекпоинты инвалидируются от переноса репо между
    /// машинами/папками (ревью-находка).
    /// What the window names as the recogniser: the model, its quantization and the transcribe.cpp build, or Whisper's
    /// model and compute.
    pub fn label(&self) -> String {
        match self {
            AsrChoice::Ggml { model, build, .. } => {
                let quant = model.file.trim_end_matches(".gguf").rsplit('-').next().unwrap_or(model.file);
                let on = match build {
                    crate::engines::tcpp_asr::Build::Cuda => "CUDA",
                    crate::engines::tcpp_asr::Build::Cuda12 => "CUDA 12.9",
                    crate::engines::tcpp_asr::Build::Vulkan => "Vulkan",
                    crate::engines::tcpp_asr::Build::Cpu => "CPU",
                };
                format!("{} {quant} ({on})", model.name)
            }
            AsrChoice::CrisperWhisper { choice, .. } => format!("CrisperWhisper 2.0 turbo ({})", server_device(choice)),
            AsrChoice::Server { model, choice, .. } => {
                let quant = model.file.trim_end_matches(".gguf").rsplit('-').next().unwrap_or(model.file);
                format!("{} {quant} (audio.cpp, {})", model.name, server_device(choice))
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            AsrChoice::Ggml { model, .. } => format!("transcribe.cpp ({})", model.file),
            AsrChoice::CrisperWhisper { choice, .. } => format!("CrisperWhisper 2.0 turbo (intended, {choice})"),
            AsrChoice::Server { model, .. } => format!("audiocpp_server ({})", model.file),
        }
    }

    /// Whether it transcribes `lang` (`""` or `auto` is any).
    pub fn knows(&self, lang: &str) -> bool {
        lang.is_empty()
            || lang == "auto"
            || match self {
                AsrChoice::Ggml { model, .. } | AsrChoice::Server { model, .. } => crate::engines::tcpp_asr::knows(model, lang),
                AsrChoice::CrisperWhisper { .. } => {
                    let primary = lang.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
                    acpp_server::language::whisper_code(&primary).is_ok()
                }
            }
    }
}

pub(crate) fn giga_language(id: &str, language: &str) -> Result<(), &'static str> {
    let model = tcpp_asr::model(id).ok_or("unsupported_model")?;
    if matches!(language, "" | "auto") || (id == acpp::GIGAAM && language == "ru")
        || (id == acpp::GIGAAM_MULTILINGUAL && language.split('-')
            .all(|code| !code.is_empty() && code != "auto" && tcpp_asr::knows(model, code))) {
        return Ok(());
    }
    Err("unsupported_language")
}

struct WhisperInputs {
    engine_dir: PathBuf,
    langid: PathBuf,
    prompt: Option<String>,
}

#[derive(Clone)]
pub(crate) struct ServerPlan {
    repo_root: PathBuf,
    models_root: PathBuf,
    pub(crate) build: acpp_server::asset::Build,
    pub(crate) id: &'static str,
    snapshot: JobSnapshot,
    target: Option<String>,
    binding: serde_json::Value,
    live: Option<Arc<LiveInstance>>,
    giga: Option<acpp_server::ModelEntry>,
}

pub(crate) struct LiveInstance<S = acpp_server::Server> {
    server: Mutex<Arc<S>>,
    stream: Option<StreamPin>,
    id: &'static str,
    unload: fn(Arc<S>, &'static str),
}

impl<S> Drop for LiveInstance<S> {
    fn drop(&mut self) {
        (self.unload)(self.server.get_mut().unwrap_or_else(|p| p.into_inner()).clone(), self.id);
    }
}

#[derive(PartialEq)]
struct StreamPin {
    config: acpp_server::ServerConfig,
    files: Vec<speech_setup::FileIdentity>,
    target: Option<String>,
    external: Option<std::ffi::OsString>,
}

impl StreamPin {
    fn capture(plan: &ServerPlan, config: &acpp_server::ServerConfig) -> Result<Self, String> {
        use acpp_server::asset::Build;

        if !plan.snapshot.belongs_to(&plan.repo_root, &plan.models_root)
            || config.backend != plan.build.backend() {
            return Err("selection_changed".into());
        }
        if let Some(launch) = super::models::LAUNCH.get().filter(|launch| launch.root == plan.repo_root) {
            if launch.library != plan.models_root { return Err("selection_changed".into()); }
            if config.backend == acpp_server::Backend::Cuda && !launch.unchanged() {
                return Err("visibility_changed".into());
            }
        }
        // A replacement may have its own instance directory and unrelated catalogue entries.
        let mut config = config.clone();
        config.data_dir.clear();
        config.models.retain(|entry| entry.id == plan.id);
        let [entry] = config.models.as_slice() else { return Err("model_missing".into()) };
        if plan.giga.as_ref().is_some_and(|expected| expected != entry) {
            return Err("generation_changed".into());
        }
        let base = acpp::SERVER_ASR.iter().find(|base| acpp::live_id(base) == Some(plan.id))
            .ok_or("unsupported_model")?;
        let (unit, _) = tcpp_asr::recognition_member(base)?;
        let vad = entry.session_options.get("gigaam_asr.vad_model_path")
            .map(|value| value.as_str().map(Path::new).ok_or("invalid_selection")).transpose()?;
        let mut files = Vec::new();
        for path in [config.exe.as_path(), entry.path.as_path()].into_iter().chain(vad) {
            let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            files.push(speech_setup::opened_identity(&file).map_err(|e| e.to_string())?);
        }
        // Addressed CUDA placement can select a different runtime for the physical card.
        let build = if plan.target.is_some() && config.backend == acpp_server::Backend::Cuda {
            [Build::Cuda12, Build::Cuda13].into_iter().find(|build|
                config.exe.parent().is_some_and(|dir| dir.ends_with(build.folder())))
                .ok_or("backend_conflict")?
        } else { plan.build };
        let server = acpp::server_unit(build);
        for component in [Some(unit), Some(server), acpp::runtime_component(build),
            vad.map(|_| "silero-vad")].into_iter().flatten() {
            plan.snapshot.check_separation_generation(component).map_err(|e| e.to_string())?;
        }
        Ok(Self { config, files, target: plan.target.clone(),
            external: std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER") })
    }
}

impl<S> LiveInstance<S> {
    pub(crate) fn new(plan: &ServerPlan, server: Arc<S>, config: impl Fn(&S) -> &acpp_server::ServerConfig,
        unload: fn(Arc<S>, &'static str)) -> Result<Self, String>
    {
        let mut live = Self { server: Mutex::new(server.clone()), stream: None, id: plan.id, unload };
        if acpp::SERVER_ASR.iter().any(|base| acpp::live_id(base) == Some(plan.id)) {
            live.stream = Some(StreamPin::capture(plan, config(&server))?);
        }
        Ok(live)
    }

    pub(crate) fn resolve(&self, plan: &ServerPlan, held: &MutexGuard<'_, ()>,
        stop: &LiveStop, connect: impl FnOnce(&MutexGuard<'_, ()>) -> Result<Arc<S>, String>,
        config: impl Fn(&S) -> &acpp_server::ServerConfig, alive: impl Fn(&S) -> bool) -> Result<Arc<S>, String>
    {
        let pin = self.stream.as_ref().ok_or("missing_contract")?;
        if stop.switched() { return Err(crate::jobs::CANCELLED.into()); }
        if StreamPin::capture(plan, &pin.config)? != *pin { return Err("generation_changed".into()); }
        let candidate = plan.dispatch(|_| {
            if stop.switched() { return Err(crate::jobs::CANCELLED.into()); }
            connect(held)
        }).map_err(|error| if stop.switched() { crate::jobs::CANCELLED.to_string() } else { error })?;
        let mut server = self.server.lock().map_err(|_| "live_poisoned")?;
        let checked = plan.dispatch(|plan| {
            if stop.switched() { return Err(crate::jobs::CANCELLED.into()); }
            if !alive(&candidate) || StreamPin::capture(plan, config(&candidate))? != *pin {
                return Err("generation_changed".into());
            }
            if stop.switched() { return Err(crate::jobs::CANCELLED.into()); }
            Ok(())
        });
        if let Err(error) = checked {
            if !Arc::ptr_eq(&candidate, &server) { (self.unload)(candidate, self.id); }
            return Err(if stop.switched() { crate::jobs::CANCELLED.to_string() } else { error });
        }
        *server = candidate.clone();
        Ok(candidate)
    }
}

impl ServerPlan {
    pub(crate) fn for_choice(choice: &AsrChoice) -> Result<Option<Self>, String> {
        let (repo, root, backend, id) = match choice {
            AsrChoice::Server { repo_root, models_root, choice, model, .. } =>
                (repo_root, models_root, choice, model.id),
            AsrChoice::CrisperWhisper { repo_root, models_root, choice, .. } =>
                (repo_root, models_root, choice, acpp::CRISPERWHISPER),
            AsrChoice::Ggml { .. } => return Err("unsupported_model".into()),
        };
        Self::new(repo, root, acpp::build_for(backend)?, id, acpp::audio_snapshot(repo)?).map(Some)
    }

    pub(crate) fn new(repo: &Path, root: &Path, build: acpp_server::asset::Build, id: &'static str,
        snapshot: JobSnapshot) -> Result<Self, String>
    {
        let stage = match id {
            acpp::DIAR => "diar_backend",
            acpp::SMART_TURN => "tts_backend",
            _ => "asr_backend",
        };
        let binding = snapshot.audio_stage_binding(stage).map_err(|e| e.to_string())?;
        let target = acpp::recognition_target(repo, build, id, &snapshot)?;
        Ok(Self { repo_root: repo.into(), models_root: root.into(), build, id, snapshot, target, binding,
            live: None, giga: None })
    }

    pub(crate) fn with_giga(mut self, settings: Option<&super::profiles::GigaSettings>) -> Result<Self, String> {
        if let Some(settings) = settings {
            if settings.model != self.id || settings.backend != acpp::backend_key(self.build.backend())
                || !self.snapshot.belongs_to(&self.repo_root, &self.models_root) {
                return Err("selection_changed".into());
            }
            self.giga = Some(acpp::giga_entry(&self.snapshot, settings)?);
        }
        Ok(self)
    }

    pub(crate) fn has_giga_profile(&self) -> bool {
        self.giga.is_some()
    }

    pub(crate) fn activate_live(mut self, stop: &LiveStop, current: Option<&Self>) -> Result<Self, String> {
        if let Some(old) = current.filter(|old| old.id == self.id && old.key() == self.key() && old.build == self.build) {
            let same = self.snapshot.same_live_plan(&old.snapshot, self.id, acpp::backend_key(self.build.backend()))
                .map_err(|e| e.to_string())?;
            if !same { return Err("busy".into()); }
            if old.giga == self.giga {
                self.live = old.live.clone();
                if self.live.as_ref().is_some_and(|live| live.stream.is_some()) {
                    let held = acpp::try_one_at_a_time(self.key()).ok_or("busy")?;
                    self.resolve_stream(&held, stop)?;
                } else {
                    self.instance()?;
                }
                return Ok(self);
            }
        }
        if stop.stopped.load(Ordering::Acquire) { return Err(crate::jobs::CANCELLED.into()); }
        let held = acpp::try_one_at_a_time(self.key()).ok_or("busy")?;
        let server = self.open(&held, Some(stop))?;
        self.live = Some(Arc::new(LiveInstance::new(&self, server, acpp_server::Server::config,
            acpp::defer_unload_one)?));
        Ok(self)
    }

    pub(crate) fn instance(&self) -> Result<Arc<acpp_server::Server>, String> {
        let instance = self.live.as_ref().ok_or("missing_contract")?;
        let server = instance.server.lock().map_err(|_| "live_poisoned")?;
        if !server.alive() { return Err("generation_changed".into()); }
        Ok(server.clone())
    }

    pub(crate) fn resolve_stream(&self, held: &MutexGuard<'_, ()>, stop: &LiveStop)
        -> Result<Arc<acpp_server::Server>, String>
    {
        let live = self.live.as_ref().ok_or("missing_contract")?;
        live.resolve(self, held, stop, |held| {
            if self.target.is_none() && std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none() {
                let mut path = acpp::exe(&self.repo_root, self.build);
                let _program = acpp::bind_program(&self.snapshot, self.build, &mut path)?;
                let missing = acpp::missing_beside(&self.repo_root, self.build, &path);
                if !missing.is_empty() {
                    return Err(t!("acpp-no-libraries", files = missing.join(", ")));
                }
            }
            self.connect(held, Some(stop))
        }, acpp_server::Server::config, acpp_server::Server::alive)
    }

    pub(crate) fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    pub(crate) fn key(&self) -> &str {
        self.target.as_deref().unwrap_or(acpp::backend_key(self.build.backend()))
    }

    pub(crate) fn wait(&self) -> Result<(), String> {
        if let Some(target) = &self.target {
            acpp::DeviceSession::wait_recognition(target, crate::jobs::check_cancelled)?;
        }
        Ok(())
    }

    pub(crate) fn check_profile(&self, profile: &super::profiles::ProfileSelection) -> Result<(), String> {
        if let Some(target) = &profile.target_id {
            let assignment = self.snapshot.audio_assignment(&profile.route_id).map_err(|e| e.to_string())?;
            if let Some(assignment) = assignment {
                if assignment.request.requested_target_id != *target ||
                    self.target.as_ref() != Some(&assignment.candidate.target_id) {
                    return Err("device_changed".into());
                }
            } else if self.target.as_ref() != Some(target) &&
                !(self.build == acpp_server::asset::Build::Cpu &&
                    *target == crate::components::capabilities::targets::target_id("cpu", ())) {
                return Err("not_planned".into());
            }
        }
        Ok(())
    }

    pub(crate) fn dispatch<T>(&self, receive: impl FnOnce(&Self) -> Result<T, String>) -> Result<T, String> {
        crate::jobs::check_cancelled()?;
        let stage = match self.id {
            acpp::DIAR => "diar_backend",
            acpp::SMART_TURN => "tts_backend",
            _ => "asr_backend",
        };
        if self.snapshot.audio_stage_binding(stage).map_err(|e| e.to_string())? != self.binding ||
            acpp::recognition_target(&self.repo_root, self.build, self.id, &self.snapshot)? != self.target {
            return Err("selection_changed".into());
        }
        receive(self)
    }

    pub(crate) fn open(&self, held: &MutexGuard<'_, ()>, stop: Option<&LiveStop>)
        -> Result<Arc<acpp_server::Server>, String>
    {
        if self.live.is_some() { return self.instance(); }
        self.dispatch(|plan| plan.connect(held, stop))
    }

    fn connect(&self, held: &MutexGuard<'_, ()>, stop: Option<&LiveStop>)
        -> Result<Arc<acpp_server::Server>, String>
    {
        let running = AtomicBool::new(false);
        let cancel = stop.filter(|s| !s.finishing.load(Ordering::Acquire)).map_or(&running, |s| &s.stopped);
        let open = || acpp::DeviceSession::recognition(&self.repo_root, &self.models_root, self.build, self.id,
            &self.snapshot, &self.target, cancel, held);
        match &self.giga {
            Some(entry) => acpp::GIGA_ENTRY.sync_scope(entry.clone(), open),
            None => open(),
        }
    }
}

/// A recogniser in the server of a job: its weights leave the card when the job lets it go, the server stays.
struct ServerUnloading {
    plan: ServerPlan,
    whisper: Option<WhisperInputs>,
    detector: Option<HelperPlan>,
    last: Option<Arc<acpp_server::Server>>,
    /// The stop flag of the Live conversation this recogniser hears, when it hears one.
    stop: Option<Arc<LiveStop>>,
}

impl Drop for ServerUnloading {
    fn drop(&mut self) {
        if self.plan.live.is_some() { return; }
        let Some(server) = self.last.take() else { return };
        if self.stop.is_some() || self.plan.target.is_some() {
            // Stop and switch join the listener. Even before stop, an error drops this Live file recogniser
            // before the phrase stream that may still own the same gate.
            acpp::defer_unload_one(server, self.plan.id);
            return;
        }
        let backend = server.config().backend;
        unload_batch(acpp::backend_key(backend), &server, || acpp_server::SERVERS.running(backend), |server| {
            if let Err(e) = server.unload(&[self.plan.id]) {
                tracing::error!("[ERROR] audiocpp_server {} did not unload {}: {e}", server.pid(), self.plan.id);
            }
        });
    }
}

fn unload_batch<S>(
    key: &str, last: &Arc<S>, running: impl FnOnce() -> Option<Arc<S>>, unload: impl FnOnce(&S),
) {
    let _held = acpp::one_at_a_time(key);
    // A catalogue change can replace the process while Drop waits for its gate.
    if running().is_some_and(|current| Arc::ptr_eq(last, &current)) {
        unload(last);
    }
}

#[derive(Default)]
pub(crate) struct LiveStop {
    pub stopped: AtomicBool,
    finishing: AtomicBool,
}

impl LiveStop {
    pub fn finish(&self) {
        self.finishing.store(true, Ordering::Relaxed);
        self.stopped.store(true, Ordering::Release);
    }

    pub fn switched(&self) -> bool {
        self.stopped.load(Ordering::Acquire) && !self.finishing.load(Ordering::Relaxed)
    }
}

pub(crate) fn job_gate(
    key: &str, check_cancelled: impl Fn() -> Result<(), String>,
) -> Result<MutexGuard<'static, ()>, String> {
    loop {
        check_cancelled()?;
        if let Some(held) = acpp::try_one_at_a_time(key) {
            check_cancelled()?;
            return Ok(held);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub(crate) fn recognition_gate(key: &str, stop: Option<&LiveStop>) -> Result<std::sync::MutexGuard<'static, ()>, String> {
    let Some(stop) = stop else {
        return match crate::jobs::current() {
            Some(_) => job_gate(key, crate::jobs::check_cancelled),
            None => Ok(acpp::one_at_a_time(key)),
        };
    };
    // Only a request entering after a normal finish may flush. Never restart an interrupted wait.
    if stop.stopped.load(Ordering::Acquire) {
        if stop.finishing.load(Ordering::Relaxed) {
            return crate::engines::acpp::try_one_at_a_time(key).ok_or_else(|| crate::jobs::CANCELLED.to_string());
        }
        return Err(crate::jobs::CANCELLED.to_string());
    }
    let guard = crate::engines::acpp::one_at_a_time_or_cancel(key, &stop.stopped)?;
    if stop.stopped.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.to_string());
    }
    Ok(guard)
}

fn server_recognition<S, T>(
    key: &str, stop: Option<&LiveStop>, last: &mut Option<Arc<S>>,
    mut resolve: impl FnMut(&MutexGuard<'_, ()>) -> Result<Arc<S>, String>,
    mut request: impl FnMut(Arc<S>) -> Result<T, dub_asr::AsrError>,
) -> Result<T, dub_asr::AsrError> {
    let held = recognition_gate(key, stop).map_err(dub_asr::AsrError::Parakeet)?;
    let cancelled = || stop.map_or_else(crate::jobs::cancelled, LiveStop::switched);
    let mut retried = false;
    loop {
        let server = resolve(&held).map_err(dub_asr::AsrError::Parakeet)?;
        *last = Some(server.clone());
        if cancelled() {
            return Err(dub_asr::AsrError::Parakeet(crate::jobs::CANCELLED.to_string()));
        }
        match request(server) {
            Err(e) if !retried && dropped(&e) && !cancelled() && stop.is_none() => {
                tracing::warn!("audiocpp_server dropped the recognition ({e}); asking once more");
                retried = true;
            }
            other => return other,
        }
    }
}

#[cfg(test)]
pub(crate) fn test_recognition<T>(
    key: &str, stop: Option<&LiveStop>, mut request: impl FnMut() -> Result<T, dub_asr::AsrError>,
) -> Result<T, dub_asr::AsrError> {
    server_recognition(key, stop, &mut None, |_| Ok(Arc::new(())), |_| request())
}

fn recognition_options(
    id: &str, whisper: Option<&WhisperInputs>,
) -> Result<(Language, Option<String>), dub_asr::AsrError> {
    match id {
        acpp::CRISPERWHISPER => {
            let WhisperInputs { engine_dir, langid, prompt } = whisper.ok_or_else(||
                dub_asr::AsrError::Parakeet("missing Whisper language inputs".into()))?;
            Ok((Language::Whisper { engine_dir: engine_dir.clone(), langid: langid.clone() }, prompt.clone()))
        }
        acpp::NEMOTRON | acpp::GIGAAM_MULTILINGUAL => Ok((Language::Told, None)),
        acpp::PARAKEET | acpp::ULTRA | acpp::GIGAAM => Ok((Language::Own, None)),
        _ => Err(dub_asr::AsrError::Parakeet("unsupported_model".into())),
    }
}

impl ServerUnloading {
    fn recognize<T>(
        &mut self, wav: &Path, lang: &str,
        mut request: impl FnMut(&mut dub_asr::acpp::AcppAsr, &str) -> Result<T, dub_asr::AsrError>,
    ) -> Result<T, dub_asr::AsrError> {
        // Resolve once before taking the ASR gate: both stages may share a device.
        let heard;
        let lang = if self.whisper.is_some() && (lang.trim().is_empty() || lang.trim().eq_ignore_ascii_case("auto")) {
            if self.stop.as_deref().is_some_and(LiveStop::switched) {
                return Err(dub_asr::AsrError::Parakeet(crate::jobs::CANCELLED.into()));
            }
            let plan = self.detector.as_ref().ok_or_else(|| dub_asr::AsrError::Parakeet("missing language plan".into()))?;
            heard = dub_asr::acpp::detect_whisper(wav, |head| plan.detect(head, &[]).map(|guess| guess.ranked))?;
            heard.as_str()
        } else {
            lang
        };
        server_recognition(
            self.plan.key(), self.stop.as_deref(), &mut self.last,
            |held| self.plan.open(held, self.stop.as_deref()),
            |server| {
                let (language, prompt) = recognition_options(self.plan.id, self.whisper.as_ref())?;
                let mut engine = dub_asr::acpp::AcppAsr::new(server, self.plan.id, language).with_prompt(prompt);
                request(&mut engine, lang)
            },
        )
    }
}

fn serial_batch<T>(files: &[PathBuf], lang: &str,
    mut recognize: impl FnMut(&Path, &str) -> Result<T, dub_asr::AsrError>,
) -> Vec<Result<T, dub_asr::AsrError>> {
    files.iter().map(|file| recognize(file, lang)).collect()
}

impl dub_asr::AsrEngine for ServerUnloading {
    fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<dub_asr::Segment>, dub_asr::AsrError> {
        self.recognize(wav, lang, |engine, language| engine.transcribe(wav, language))
    }
    fn transcribe_turns(&mut self, wav: &Path, turns: &[dub_asr::Turn], lang: &str) -> Result<Vec<dub_asr::SpeakerSegment>, dub_asr::AsrError> {
        self.recognize(wav, lang, |engine, language| engine.transcribe_turns(wav, turns, language))
    }
    /// The server takes one request at a time: the batch is asked file by file instead of all beside itself, whose
    /// parallel requests made the server drop every one but the first.
    fn transcribe_many(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<String, dub_asr::AsrError>> {
        serial_batch(files, lang, |file, language| self.transcribe(file, language)
            .map(|segs| dub_asr::join_text(segs.iter().map(|s| s.text.as_str()))))
    }
    fn transcribe_many_words(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<Vec<dub_asr::Word>, dub_asr::AsrError>> {
        serial_batch(files, lang, |file, language| self.transcribe(file, language)
            .map(|segs| segs.into_iter().flat_map(|s| s.words).collect()))
    }
}

/// Whether the error is the connection to the server, not what it heard.
fn dropped(e: &dub_asr::AsrError) -> bool {
    let told = e.to_string();
    told.contains("error sending request") || told.contains("request or response body error") || told.contains("connection")
}

pub fn build_engine(choice: &AsrChoice, prompt: Option<String>) -> Result<Box<dyn dub_asr::AsrEngine>, String> {
    build(choice, prompt, None, ServerPlan::for_choice(choice)?, true, None)
}

pub(crate) fn planned_engine(choice: &AsrChoice, prompt: Option<String>, plan: Option<ServerPlan>, lang: &str)
    -> Result<Box<dyn dub_asr::AsrEngine>, String>
{
    build(choice, prompt, None, plan, lang.trim().is_empty() || lang.trim().eq_ignore_ascii_case("auto"), None)
}

/// The Live conversation's recogniser: `stop` is the conversation's stop flag, so a recogniser let go on Stop recording
/// or on a change of the recogniser does not wait for the gate another stage may hold (see `ServerUnloading::drop`).
pub(crate) fn build_engine_live(choice: &AsrChoice, stop: Arc<LiveStop>, snapshot: JobSnapshot,
    plan: Option<ServerPlan>, auto: bool) -> Result<Box<dyn dub_asr::AsrEngine>, String> {
    build(choice, None, Some(stop), plan, auto, Some(snapshot))
}

fn build(choice: &AsrChoice, prompt: Option<String>, stop: Option<Arc<LiveStop>>, plan: Option<ServerPlan>,
    auto: bool, pinned: Option<JobSnapshot>) -> Result<Box<dyn dub_asr::AsrEngine>, String> {
    tracing::info!("recognition: {} [{}]", choice.label(), choice.describe());
    let repo = match choice {
        AsrChoice::Ggml { .. } => return Err("unsupported_model".into()),
        AsrChoice::CrisperWhisper { repo_root, .. } | AsrChoice::Server { repo_root, .. } => repo_root.as_path(),
    };
    let snapshot = match &plan {
        Some(plan) => plan.snapshot.clone(),
        None => match pinned {
            Some(snapshot) => snapshot,
            None => acpp::audio_snapshot(repo)?,
        },
    };
    let engine: Box<dyn dub_asr::AsrEngine> = match choice {
        AsrChoice::Ggml { .. } => return Err("unsupported_model".into()),
        AsrChoice::CrisperWhisper { models_root, build: language_build, .. }
        | AsrChoice::Server { models_root, build: language_build, .. } => {
            let id = if let AsrChoice::Server { model, .. } = choice {
                model.id
            } else {
                acpp::CRISPERWHISPER
            };
            let plan = plan.ok_or("missing_contract")?;
            if plan.id != id || plan.models_root != *models_root || plan.repo_root != repo {
                return Err("selection_changed".into());
            }
            let detector = if id == acpp::CRISPERWHISPER && auto {
                let detector = HelperPlan::pinned(models_root, "langid", &dub_tcpp::LANGID, snapshot.clone())?;
                if detector.build != *language_build {
                    return Err("selection_changed".into());
                }
                Some(detector)
            } else {
                None
            };
            let whisper = if id == acpp::CRISPERWHISPER {
                let (engine_dir, langid) = if let Some(detector) = &detector {
                    detector.language_inputs.clone().ok_or("missing language inputs")?
                } else {
                    (dub_tcpp::engine_dir(models_root, *language_build), dub_tcpp::helper_path(models_root, &dub_tcpp::LANGID))
                };
                Some(WhisperInputs { engine_dir, langid, prompt })
            } else {
                None
            };
            if stop.is_none() {
                plan.wait()?;
            }
            let server = if plan.live.is_some() {
                plan.instance()?
            } else {
                let held = recognition_gate(plan.key(), stop.as_deref())?;
                plan.open(&held, stop.as_deref())?
            };
            Box::new(ServerUnloading {
                plan,
                whisper,
                detector,
                last: Some(server),
                stop: stop.clone(),
            })
        }
    };
    let engine = match choice {
        AsrChoice::Server { models_root, build, model, .. } if auto && dub_asr::tcpp::told_the_language(model) => {
            TcppRoute::new("langid", "langid", *build).check(&snapshot, "langid", *build)?;
            let root = tcpp_asr::common_root(&snapshot, models_root, *build, None)?;
            dub_asr::tcpp::with_heard_language(engine, &root, *build, model)
        }
        _ => engine,
    };
    Ok(Box::new(LoadRetry { engine, stop }))
}

struct LoadRetry {
    engine: Box<dyn dub_asr::AsrEngine>,
    stop: Option<Arc<LiveStop>>,
}

fn retry_load<T>(
    stop: Option<&LiveStop>, run: impl FnMut() -> Result<T, dub_asr::AsrError>,
    wait: impl FnMut(std::time::Duration),
) -> Result<T, dub_asr::AsrError> {
    library_retry::retry(run, |result| result.as_ref().is_err_and(library_retry::transient_asr),
        || crate::jobs::cancelled() || stop.is_some_and(LiveStop::switched), wait)
        .map_err(dub_asr::AsrError::Parakeet)?
}

fn retry_load_batch<T>(
    count: usize, stop: Option<&LiveStop>, run: impl FnMut() -> Vec<Result<T, dub_asr::AsrError>>,
    wait: impl FnMut(std::time::Duration),
) -> Vec<Result<T, dub_asr::AsrError>> {
    use dub_asr::AsrError::Parakeet;
    // Only a shared failure before recognition produces the same load error for every input.
    let result = library_retry::retry(run, |batch| {
        let Some(Err(error @ Parakeet(message))) = batch.first() else { return false };
        batch.len() == count && library_retry::transient_asr(error)
            && batch.iter().all(|item| matches!(item, Err(Parakeet(other)) if other == message))
    }, || crate::jobs::cancelled() || stop.is_some_and(LiveStop::switched), wait);
    match result {
        Ok(batch) => batch,
        Err(cancelled) => (0..count).map(|_| Err(Parakeet(cancelled.clone()))).collect(),
    }
}

impl dub_asr::AsrEngine for LoadRetry {
    fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<dub_asr::Segment>, dub_asr::AsrError> {
        retry_load(self.stop.as_deref(), || self.engine.transcribe(wav, lang), std::thread::sleep)
    }

    fn transcribe_turns(&mut self, wav: &Path, turns: &[dub_asr::Turn], lang: &str) -> Result<Vec<dub_asr::SpeakerSegment>, dub_asr::AsrError> {
        retry_load(self.stop.as_deref(), || self.engine.transcribe_turns(wav, turns, lang), std::thread::sleep)
    }

    fn transcribe_many(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<String, dub_asr::AsrError>> {
        retry_load_batch(files.len(), self.stop.as_deref(), || self.engine.transcribe_many(files, lang), std::thread::sleep)
    }

    fn transcribe_many_words(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<Vec<dub_asr::Word>, dub_asr::AsrError>> {
        retry_load_batch(files.len(), self.stop.as_deref(), || self.engine.transcribe_many_words(files, lang), std::thread::sleep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dub_asr::AsrError::Parakeet;

    const LOAD: &str = r"E:\AI\Speech Studio\models\transcribe-engine\transcribe.dll: LoadLibraryExW failed";

    #[test]
    fn load_retry_recovers_once_or_returns_the_last_failure() {
        let mut calls = 0;
        let result = retry_load(None, || {
            calls += 1;
            if calls == 1 { Err(Parakeet(LOAD.into())) } else { Ok("heard") }
        }, |_| {});
        assert_eq!(result.unwrap(), "heard");
        assert_eq!(calls, 2);

        calls = 0;
        let result = retry_load(None, || {
            calls += 1;
            Err::<(), _>(Parakeet(format!(r"C:\{calls}\transcribe.dll: LoadLibraryExW failed")))
        }, |_| {});
        assert_eq!(calls, 3);
        assert!(matches!(result, Err(Parakeet(message)) if message == r"C:\3\transcribe.dll: LoadLibraryExW failed"));
    }

    #[test]
    fn load_retry_preserves_permanent_errors_and_success() {
        for error in [
            Parakeet(format!("{LOAD} (os error 126)")),
            Parakeet(format!("{LOAD} (os error 127)")),
            Parakeet(format!("model damaged: {LOAD}")),
            Parakeet("unexpected LoadLibraryExW failed".into()),
            Parakeet(crate::jobs::CANCELLED.into()),
            dub_asr::AsrError::Io(LOAD.into()),
        ] {
            let expected = error.to_string();
            let mut calls = 0;
            let mut failure = Some(error);
            let result = retry_load(None, || {
                calls += 1;
                failure.take().map_or(Ok(()), Err)
            }, |_| panic!("unexpected backoff"));
            assert_eq!(result.unwrap_err().to_string(), expected);
            assert_eq!(calls, 1);
        }
        let mut calls = 0;
        let result = retry_load(None, || { calls += 1; Ok(LOAD) }, |_| panic!("unexpected backoff"));
        assert_eq!(result.unwrap(), LOAD);
        assert_eq!(calls, 1);
    }

    #[test]
    fn load_retry_never_replays_mixed_or_empty_batches() {
        let mut calls = 0;
        let batch = retry_load_batch(4, None, || {
            calls += 1;
            vec![Ok(7), Err(Parakeet(LOAD.into())), Ok(9), Err(Parakeet("bad model".into()))]
        }, |_| panic!("unexpected backoff"));
        assert_eq!(calls, 1);
        assert!(matches!(batch.as_slice(), [Ok(7), Err(Parakeet(load)), Ok(9), Err(Parakeet(model))]
            if load == LOAD && model == "bad model"));

        calls = 0;
        let empty = retry_load_batch::<()>(0, None, || { calls += 1; Vec::new() }, |_| panic!("unexpected backoff"));
        assert!(empty.is_empty());
        assert_eq!(calls, 1);
    }

    #[test]
    fn load_retry_repeats_shared_detection_only_until_work_starts() {
        let mut calls = 0;
        let failure = || Err(Parakeet(format!("parakeet: {LOAD}, but system did not report the error")));
        let batch = retry_load_batch(2, None, || {
            calls += 1;
            if calls == 1 { vec![failure(), failure()] } else { vec![failure(), Ok(42)] }
        }, |_| {});
        assert_eq!(calls, 2);
        assert!(matches!(batch.as_slice(), [Err(Parakeet(_)), Ok(42)]));
    }

    #[test]
    fn eng_helpers_cancel_discards_late_results_and_permits_repeat() {
        let stopped = std::cell::Cell::new(true);
        let check = || if stopped.get() { Err(crate::jobs::CANCELLED.to_string()) } else { Ok(()) };
        let cancelled = Err(crate::jobs::CANCELLED.to_string());
        assert_eq!(helper_request(check, || unreachable!()), cancelled);
        stopped.set(false);
        assert_eq!(helper_request(check, || {
            stopped.set(true);
            Ok(1)
        }), cancelled);
        stopped.set(false);
        assert_eq!(helper_request(check, || Ok(2)), Ok(2));
    }

    #[test]
    fn eng_helpers_silence_and_partial_frame_keep_probabilities() {
        use dub_asr::vad::{speech, validate_frames, VadConfig, FRAME};
        let samples = FRAME * 10 + 1;
        let probs = [0.01; 11];
        validate_frames(&probs, samples).unwrap();
        assert!(speech(&probs, samples, &VadConfig::default()).is_empty());
        assert!(validate_frames(&probs[..10], samples).is_err());
        assert!(validate_frames(&[f32::NAN], 1).is_err());
        assert_eq!(speech(&[0.9; 11], samples, &VadConfig::default()), [(0., samples as f64 / 16_000.)]);
    }

    #[test]
    fn stop_interrupts_a_live_gate_wait_but_a_batch_waits_for_release() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        use std::time::Duration;

        const KEY: &str = "test-live-asr-stop";
        let deadline = Duration::from_secs(5);
        let stop = LiveStop::default();
        std::thread::scope(|scope| {
            let held = crate::engines::acpp::one_at_a_time(KEY);
            let (ready, waiting) = channel();
            let (live, live_result) = channel();
            let (batch, batch_result) = channel();
            let live_ready = ready.clone();
            let flag = &stop;
            scope.spawn(move || {
                live_ready.send(()).unwrap();
                let result: Result<(), _> = test_recognition(KEY, Some(flag), || panic!("transcribed after cancellation"));
                live.send(matches!(result, Err(dub_asr::AsrError::Parakeet(e)) if e == crate::jobs::CANCELLED)).unwrap();
            });
            scope.spawn(move || {
                ready.send(()).unwrap();
                batch.send(recognition_gate(KEY, None).map(|_| ())).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
            waiting.recv_timeout(deadline).unwrap();
            let before_stop = live_result.recv_timeout(Duration::from_millis(150));
            stop.stopped.store(true, Ordering::SeqCst);
            let stopped = live_result.recv_timeout(deadline);
            let before_release = batch_result.recv_timeout(Duration::from_millis(150));
            drop(held);
            assert_eq!(before_stop, Err(RecvTimeoutError::Timeout));
            assert!(stopped.unwrap());
            assert_eq!(before_release, Err(RecvTimeoutError::Timeout));
            assert_eq!(batch_result.recv_timeout(deadline).unwrap(), Ok(()));
        });
        assert_eq!(recognition_gate(KEY, Some(&stop)).unwrap_err(), crate::jobs::CANCELLED);
        stop.stopped.store(false, Ordering::SeqCst);
        assert!(test_recognition(KEY, Some(&stop), || Ok(())).is_ok());
    }

    #[test]
    fn the_last_file_recognition_runs_once_on_finish_only_if_the_server_is_free() {
        use std::sync::mpsc::channel;
        use std::time::Duration;

        const KEY: &str = "test-live-file-flush";
        let finish = LiveStop::default();
        finish.finish();
        let switch = LiveStop::default();
        switch.stopped.store(true, Ordering::Release);
        let (send, result) = channel();
        std::thread::scope(|scope| {
            let held = crate::engines::acpp::one_at_a_time(KEY);
            scope.spawn(|| {
                let busy = test_recognition(KEY, Some(&finish), || Ok("unexpected"));
                send.send(matches!(busy, Err(dub_asr::AsrError::Parakeet(e)) if e == crate::jobs::CANCELLED)).unwrap();
            });
            let cancelled = result.recv_timeout(Duration::from_secs(5));
            drop(held);
            assert!(cancelled.unwrap());
        });
        let mut calls = 0;
        let mut recognize = || {
            calls += 1;
            assert!(crate::engines::acpp::try_one_at_a_time(KEY).is_none());
            Ok("last words")
        };
        assert!(matches!(test_recognition(KEY, Some(&switch), &mut recognize),
            Err(dub_asr::AsrError::Parakeet(e)) if e == crate::jobs::CANCELLED));
        assert_eq!(test_recognition(KEY, Some(&finish), &mut recognize).unwrap(), "last words");
        assert_eq!(calls, 1);
        assert!(crate::engines::acpp::try_one_at_a_time(KEY).is_some());
    }

    #[test]
    fn batch_unload_rechecks_the_process_after_waiting_for_the_gate() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        use std::time::Duration;

        const KEY: &str = "test-asr-batch-unload";
        let last = Arc::new(7);
        let deadline = Duration::from_secs(5);
        let (ready, waiting) = channel();
        let (send, result) = channel();
        std::thread::scope(|scope| {
            let held = acpp::one_at_a_time(KEY);
            scope.spawn(|| {
                ready.send(()).unwrap();
                unload_batch(KEY, &last, || {
                    assert!(acpp::try_one_at_a_time(KEY).is_none());
                    Some(Arc::new(7))
                }, |_| panic!("unloaded a replaced process"));
                send.send(()).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
            let before_release = result.recv_timeout(Duration::from_millis(150));
            drop(held);
            assert_eq!(before_release, Err(RecvTimeoutError::Timeout));
            result.recv_timeout(deadline).unwrap();
        });
        let mut unloaded = Vec::new();
        unload_batch(KEY, &last, || Some(last.clone()), |server| {
            assert!(acpp::try_one_at_a_time(KEY).is_none());
            unloaded.push(*server);
        });
        assert_eq!(unloaded, [7]);
        assert!(acpp::try_one_at_a_time(KEY).is_some());
    }

    #[test]
    fn reconnect_preserves_language_inputs_and_whisper_prompt() {
        let whisper = WhisperInputs {
            engine_dir: "engine".into(),
            langid: "langid".into(),
            prompt: Some("studio".to_string()),
        };
        let mut attempts = 0;
        server_recognition("test-asr-whisper-reconnect", None, &mut None, |_| Ok(Arc::new(())), |_| {
            let (language, prompt) = recognition_options(acpp::CRISPERWHISPER, Some(&whisper))?;
            let Language::Whisper { engine_dir, langid } = language else { panic!("wrong language mode") };
            assert_eq!(engine_dir, whisper.engine_dir);
            assert_eq!(langid, whisper.langid);
            assert_eq!(prompt, whisper.prompt);
            attempts += 1;
            if attempts == 1 { Err(dub_asr::AsrError::Parakeet("connection closed".into())) } else { Ok(()) }
        }).unwrap();
        assert_eq!(attempts, 2);
        assert!(recognition_options(acpp::CRISPERWHISPER, None).is_err());
        for id in [acpp::NEMOTRON, acpp::GIGAAM_MULTILINGUAL] {
            assert!(matches!(recognition_options(id, None), Ok((Language::Told, None))));
        }
        for id in [acpp::PARAKEET, acpp::GIGAAM] {
            assert!(matches!(recognition_options(id, None), Ok((Language::Own, None))));
        }
    }

    #[test]
    fn recognition_refreshes_the_server_for_each_file_and_retries_only_one_drop() {
        const KEY: &str = "test-asr-reconnect";
        let mut last = Some(Arc::new(0));
        let mut calls = Vec::new();
        let mut servers = [1, 2, 3, 4, 5, 6].into_iter();
        let mut resolve = |_: &MutexGuard<'_, ()>| {
            assert!(acpp::try_one_at_a_time(KEY).is_none());
            Ok(Arc::new(servers.next().unwrap()))
        };
        let mut transcribe = |server: Arc<i32>| {
            assert!(acpp::try_one_at_a_time(KEY).is_none());
            calls.push(*server);
            match *server {
                2 | 4 | 5 => Err(dub_asr::AsrError::Parakeet("connection closed".into())),
                6 => Err(dub_asr::AsrError::Parakeet("bad audio".into())),
                n => Ok(n),
            }
        };
        assert_eq!(server_recognition(KEY, None, &mut last, &mut resolve, &mut transcribe).unwrap(), 1);
        assert_eq!(server_recognition(KEY, None, &mut last, &mut resolve, &mut transcribe).unwrap(), 3);
        assert_eq!(last.as_deref(), Some(&3));
        assert!(server_recognition(KEY, None, &mut last, &mut resolve, &mut transcribe).is_err());
        assert_eq!(last.as_deref(), Some(&5));
        assert!(server_recognition(KEY, None, &mut last, &mut resolve, &mut transcribe).is_err());
        assert_eq!(calls, [1, 2, 3, 4, 5, 6]);
        assert_eq!(last.as_deref(), Some(&6));
        assert!(acpp::try_one_at_a_time(KEY).is_some());
    }

    #[test]
    fn a_switch_during_refresh_or_recognition_never_uses_another_server() {
        const KEY: &str = "test-asr-switch";
        let stop = LiveStop::default();
        let mut last = None;
        let cancelled: Result<(), _> = server_recognition(KEY, Some(&stop), &mut last, |_| {
            stop.stopped.store(true, Ordering::Release);
            Ok(Arc::new(1))
        }, |_| panic!("transcribed after switch"));
        assert!(matches!(cancelled, Err(dub_asr::AsrError::Parakeet(e)) if e == crate::jobs::CANCELLED));
        assert_eq!(last.as_deref(), Some(&1));
        let stop = LiveStop::default();
        let mut attempts = 0;
        let dropped: Result<(), _> = server_recognition(KEY, Some(&stop), &mut last, |_| {
            attempts += 1;
            Ok(Arc::new(2))
        }, |_| {
            stop.stopped.store(true, Ordering::Release);
            Err(dub_asr::AsrError::Parakeet("connection closed".into()))
        });
        assert!(dropped.is_err());
        assert_eq!(attempts, 1);
        assert_eq!(last.as_deref(), Some(&2));
    }

    #[test]
    fn cache_labels_survive_relocation_and_distinguish_the_selected_build() {
        let model = crate::engines::tcpp_asr::model("parakeet-v3").unwrap();
        let spec = |root: &str, build| AsrChoice::Ggml {
            models_root: root.into(),
            model,
            build,
        };
        assert_eq!(
            spec("old/models", crate::engines::tcpp_asr::Build::Cpu).label(),
            spec("new/models", crate::engines::tcpp_asr::Build::Cpu).label()
        );
        assert_eq!(spec("models", crate::engines::tcpp_asr::Build::Cpu).label(), "Parakeet TDT v3 Q8_0 (CPU)");
        assert_ne!(
            spec("models", crate::engines::tcpp_asr::Build::Cpu).label(),
            spec("models", crate::engines::tcpp_asr::Build::Cuda).label()
        );
    }

    /// SPEECH_STUDIO_ROOT: a studio root whose recognition is Nemotron 3.5; ASR_WAV: a recording; ASR_EXPECT: text the
    /// recognised recording must hold. Under Auto Nemotron is told the language VoxLingua107 hears.
    #[test]
    #[ignore]
    fn nemotron_under_auto_is_told_the_language_it_hears() {
        struct StopServers;
        impl Drop for StopServers {
            fn drop(&mut self) {
                acpp_server::SERVERS.stop_all();
            }
        }
        let _servers = StopServers;
        let root = PathBuf::from(std::env::var("SPEECH_STUDIO_ROOT").expect("SPEECH_STUDIO_ROOT"));
        let models = root.join("models");
        crate::set_ort_dylib_env(&root);
        let choice = crate::app::recognition::choice(&root, &models, "auto", "test").unwrap();
        let mut asr = build_engine(&choice, None).unwrap();
        let heard = asr.transcribe(Path::new(&std::env::var("ASR_WAV").expect("ASR_WAV")), "auto").unwrap();
        let text = dub_asr::join_text(heard.iter().map(|s| s.text.as_str()));
        eprintln!("{} {text}", choice.label());
        assert!(text.contains(&std::env::var("ASR_EXPECT").expect("ASR_EXPECT")), "{text}");
    }
}
