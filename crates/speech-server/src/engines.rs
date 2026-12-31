//! Капабилити-манифест движков синтеза: каталог (`speech_engines::catalog` — типы, описания движков, `get`, `all`,
//! `supports`) и студийные надстройки — почему движок недоступен на этой машине и дефолты выборки для повтора.

pub use speech_engines::catalog::*;

/// The Realistic-Air package of this engine build cannot speak in its own voice: a phrase without a reference is
/// dropped before its first piece, so the studio presents Audio8 as needing a library voice like Drama 3 does.
fn audio8_voice_requirement(mut engine: Engine) -> Engine {
    if engine.id == audio8::ENGINE {
        engine.needs_voice = true;
    }
    engine
}

#[cfg(speech_profile = "index_tail")]
fn index_tts2() -> Engine {
    let mut engine = speech_engines::catalog::index_tts2();
    engine.unavailable = Some(t!("audio-tools-missing", model = "IndexTTS2".to_string()));
    engine
}

pub fn get(id: &str) -> Option<Engine> {
    #[cfg(speech_profile = "index_tail")]
    if id == profiles::INDEX_MODEL { return Some(index_tts2()); }
    speech_engines::catalog::get(id).map(audio8_voice_requirement)
}

pub fn all() -> Vec<Engine> {
    let mut engines: Vec<_> = speech_engines::catalog::all().into_iter().map(audio8_voice_requirement).collect();
    #[cfg(speech_profile = "index_tail")]
    engines.push(index_tts2());
    engines
}

pub(crate) mod acpp;
mod prepared_server {
    use acpp_server::asset::Build;
    use std::path::{Path, PathBuf};

    pub(crate) fn server_root(data: &Path, models: &Path, build: Build, model: &str) -> Result<PathBuf, String> {
        let prefix = match model {
            super::qwen_runtime::ENGINE => "qwen-base:",
            super::qwen_runtime::ENGINE_STRESS => "qwen-base-ru:",
            _ => return Ok(data.to_owned()),
        };
        super::PREPARED.with_borrow(|slot| {
            let Some(binding) = slot else { return Ok(data.to_owned()) };
            if binding.models != models || binding.plan.build != Some(build) || !binding.plan.key.starts_with(prefix) {
                return Err(t!("render-model-changed"));
            }
            binding.check()?;
            Ok(binding.data.clone())
        })
    }

    pub(crate) fn server_under_gate(
        data: &Path, models: &Path, build: Build, model: &str, held: &std::sync::MutexGuard<'_, ()>,
    ) -> Result<std::sync::Arc<acpp_server::Server>, String> {
        let root = server_root(data, models, build, model)?;
        super::acpp::open_under_gate(&root, models, build, model, held)
    }
}
pub(crate) mod asr;
pub(crate) mod audio8;
pub(crate) mod denoise;
pub(crate) mod drama_abi;
pub(crate) mod duplex;
pub(crate) mod hw;
mod library_retry;
pub(crate) mod models;
pub(crate) mod presets;
pub(crate) mod profiles;
pub(crate) mod separation_target;
#[path = "engines/qwen_tts.rs"]
mod qwen_runtime;
#[path = "engines/supertonic.rs"]
mod supertonic_runtime;
pub(crate) mod stress;
pub(crate) mod recognition;
pub(crate) mod tinyasr;
pub(crate) mod tts_host;

#[derive(Clone, Debug)]
pub(crate) struct Binding {
    data: std::path::PathBuf,
    models: std::path::PathBuf,
    plan: crate::app::SynthesisPlan,
}

static RESIDENT: std::sync::Mutex<std::sync::Weak<Binding>> = std::sync::Mutex::new(std::sync::Weak::new());

type ServerGenerations = std::collections::HashMap<std::path::PathBuf, (speech_setup::FileIdentity, Option<String>)>;
static GENERATIONS: std::sync::LazyLock<std::sync::Mutex<ServerGenerations>>
    = std::sync::LazyLock::new(Default::default);

// Listening can start the shared server before any synthesis plan exists.
// Only the spawn callback can supply this proof; never infer it from a reused PID.
fn remember_server_spawn(
    generations: &mut ServerGenerations, exe: &std::path::Path,
    before: speech_setup::FileIdentity, pid: u32,
) -> Result<(), String> {
    let after = std::fs::File::open(exe).and_then(|file| speech_setup::opened_identity(&file))
        .map_err(|e| e.to_string())?;
    if before != after {
        return Err("audio.cpp executable changed; restart Speech Studio before synthesis".into());
    }
    generations.insert(exe.to_owned(), (before, Some(pid.to_string())));
    Ok(())
}

fn record_server_generation(
    generations: &mut ServerGenerations,
    exe: std::path::PathBuf, generation: speech_setup::FileIdentity, running: Option<String>, opened: bool,
) -> Result<(), String> {
    if running.is_some() && !generations.get(&exe).is_some_and(|(prior, pid)| {
        *prior == generation && (*pid == running || (opened && pid.is_none()))
    }) {
        return Err("audio.cpp executable changed; restart Speech Studio before synthesis".into());
    }
    generations.insert(exe, (generation, running));
    Ok(())
}

impl Binding {
    pub(crate) fn new(data: &std::path::Path, models: &std::path::Path, plan: crate::app::SynthesisPlan) -> Self {
        Self { data: data.into(), models: models.into(), plan }
    }

    fn current(root: &std::path::Path, key: &str) -> Result<Self, String> {
        PREPARED.with_borrow(|slot| slot.as_ref()
            .filter(|b| b.models == root && b.plan.key == key)
            .cloned().ok_or_else(|| t!("render-model-changed")))
    }

    fn check(&self) -> Result<(), String> {
        crate::app::check_requirements(&self.data, &self.models, std::slice::from_ref(&self.plan.key),
            crate::app::Readiness::Prepared(std::slice::from_ref(&self.plan))).map(|_| ()).map_err(|(_, e)| e)
    }

    fn check_server(&self, opened: bool) -> Result<(), String> {
        if !self.plan.parts.iter().any(|part| part.role == "server") { return Ok(()); }
        let build = self.plan.build.ok_or_else(|| t!("render-model-changed"))?;
        let exe = acpp::program(&self.data, build)?.path;
        let generation = std::fs::File::open(&exe).and_then(|file| speech_setup::opened_identity(&file))
            .map_err(|e| e.to_string())?;
        if !self.plan.verified_server(&generation) {
            return Err(t!("render-model-changed"));
        }
        // The audio.cpp registry outlives the TTS slot and keys processes by path, not file ID.
        let running = acpp_server::SERVERS.running(build.backend())
            .filter(|server| server.config().exe == exe && server.alive()).map(|server| server.pid().to_string());
        let mut generations = GENERATIONS.lock().unwrap_or_else(|e| e.into_inner());
        record_server_generation(&mut generations, exe, generation, running, opened)
    }

    pub(crate) fn requires_eviction(&self, prior: &Self) -> bool {
        self.plan.key == prior.plan.key && self.plan.backend == prior.plan.backend
            && (self.models != prior.models || self.data != prior.data || !self.plan.same_installation(&prior.plan))
    }

    fn resident(self) -> std::sync::Arc<Self> {
        let binding = std::sync::Arc::new(self);
        *RESIDENT.lock().unwrap_or_else(|e| e.into_inner()) = std::sync::Arc::downgrade(&binding);
        binding
    }

    pub(crate) fn acquire(&self, open: impl FnOnce() -> Result<tts_host::Tts, String>) -> Result<tts_host::Tts, String> {
        // The host has one slot and its key omits file generations. Serialize
        // inspection with acquisition, never with inference or selection writes.
        static ACQUIRE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ACQUIRE.lock().unwrap_or_else(|e| e.into_inner());
        self.check()?;
        self.check_server(false)?;
        let prior = RESIDENT.lock().unwrap_or_else(|e| e.into_inner()).upgrade();
        if prior.as_ref().is_some_and(|old| self.requires_eviction(old)) {
            tts_host::unload_if_idle(std::time::Duration::ZERO);
        }
        let engine = with_prepared(&self.data, &self.models, &self.plan, open)?;
        self.check_server(true)?;
        let actual = RESIDENT.lock().unwrap_or_else(|e| e.into_inner()).upgrade();
        if !actual.is_some_and(|b| self.models == b.models && self.data == b.data && self.plan.same_installation(&b.plan)) {
            return Err(t!("render-model-changed"));
        }
        Ok(engine)
    }

    // A resident can outlive its requesting thread. Never refresh its identity
    // from the current selection or from the next caller on a warm hit.
    pub(crate) fn run<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.check()?;
        with_prepared(&self.data, &self.models, &self.plan, work)
    }

    fn infer<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.check_server(false)?;
        let result = self.run(work)?;
        self.check_server(true)?;
        Ok(result)
    }
}

thread_local! {
    // The synchronous host captures a fresh snapshot inside each take (also on retry).
    static PREPARED: std::cell::RefCell<Option<Binding>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn with_prepared<T>(
    data: &std::path::Path, models: &std::path::Path, plan: &crate::app::SynthesisPlan,
    run: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    struct Restore(Option<Binding>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PREPARED.replace(self.0.take());
        }
    }
    let _restore = Restore(PREPARED.replace(Some(Binding::new(data, models, plan.clone()))));
    run()
}

fn check_binding(root: &std::path::Path, supertonic: bool) -> Result<Option<acpp_server::asset::Build>, String> {
    PREPARED.with_borrow(|binding| {
        let Some(expected) = binding else { return Ok(None) };
        if root != expected.models || supertonic != (expected.plan.key == supertonic_runtime::ENGINE) {
            return Err(t!("render-model-changed"));
        }
        expected.check()?;
        expected.plan.build.map(Some).ok_or_else(|| t!("render-model-changed"))
    })
}

pub(crate) mod qwen_tts {
    pub use super::qwen_runtime::*;
    pub(crate) use super::qwen_runtime::build as resolve_build;

    #[test]
    fn native_load_retries_only_unknown_loader_failures() {
        let mut calls = 0;
        let result = super::library_retry::native(std::path::Path::new("qwen.dll"), || {
            calls += 1;
            match calls {
                1 => Err(libloading::Error::LoadLibraryExWUnknown),
                2 => Err(libloading::Error::GetProcAddressUnknown),
                _ => Ok(()),
            }
        }, |_| {});
        assert!(result.unwrap_err().contains("qwen.dll: GetProcAddress"));
        assert_eq!(calls, 2);
    }

    pub struct Engine(super::qwen_runtime::Engine, std::sync::Arc<super::Binding>);

    pub(crate) type NativeModules = std::sync::Mutex<std::collections::HashMap<String, speech_setup::FileIdentity>>;

    pub(crate) fn check_library(
        loaded: &std::sync::OnceLock<NativeModules>, plan: &crate::app::SynthesisPlan,
    ) -> Result<(), String> {
        if plan.key.starts_with("qwen-custom:") || plan.key.starts_with("qwen-design:") {
            let files = plan.native_files().ok_or_else(|| t!("render-model-changed"))?;
            // The runtime retains its API even if model initialization fails after loading the DLL.
            let mut modules = loaded.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
            if files.iter().any(|(name, id)| modules.get(name).is_some_and(|prior| prior != id)) {
                return Err("Qwen native library changed; restart Speech Studio before synthesis".into());
            }
            modules.extend(files);
        }
        Ok(())
    }

    impl std::ops::Deref for Engine {
        type Target = super::qwen_runtime::Engine;
        fn deref(&self) -> &Self::Target { &self.0 }
    }

    impl Engine {
        fn open(root: &std::path::Path, build: acpp_server::asset::Build, key: String,
            load: impl FnOnce() -> Result<super::qwen_runtime::Engine, String>) -> Result<Self, String> {
            let binding = super::Binding::current(root, &key)?;
            if binding.plan.build != Some(build) {
                return Err(t!("render-model-changed"));
            }
            static LIBRARY_GENERATION: std::sync::OnceLock<NativeModules> = std::sync::OnceLock::new();
            let engine = binding.run(|| {
                check_library(&LIBRARY_GENERATION, &binding.plan)?;
                load()
            })?;
            binding.check()?;
            Ok(Self(engine, binding.resident()))
        }

        pub fn load(root: &std::path::Path, build: acpp_server::asset::Build, quant: &str, clone: bool, stress: bool) -> Result<Self, String> {
            let mode = if stress { "base-ru" } else if clone { "base" } else { "custom" };
            Self::open(root, build, format!("qwen-{mode}:{quant}"),
                || super::qwen_runtime::Engine::load(root, build, quant, clone, stress))
        }

        pub fn load_design(root: &std::path::Path, build: acpp_server::asset::Build, quant: &str) -> Result<Self, String> {
            Self::open(root, build, format!("qwen-design:{quant}"),
                || super::qwen_runtime::Engine::load_design(root, build, quant))
        }

        pub fn speak(&self, say: &Say<'_>, sink: Option<&(dyn Fn(&[f32]) + Sync)>) -> Result<Vec<f32>, String> {
            self.1.infer(|| self.0.speak(say, sink))
        }
    }

    // Model::read holds selection_writes across quantization and build capture.
    pub fn build(root: &std::path::Path) -> Result<acpp_server::asset::Build, String> {
        match super::check_binding(root, false)? {
            Some(build) => Ok(build),
            None => resolve_build(root),
        }
    }
}

mod prepared_host {
    use super::tts_host::{HostSnapshot, Tts};
    use super::{models, qwen_tts, supertonic_runtime, PREPARED};
    use std::path::Path;

    type ServiceRoots = (std::path::PathBuf, std::path::PathBuf);
    static PROFILES: std::sync::Mutex<Vec<std::sync::Weak<ServiceRoots>>> = std::sync::Mutex::new(Vec::new());

    pub(crate) fn register_profile(roots: &std::sync::Arc<ServiceRoots>) {
        let mut profiles = PROFILES.lock().unwrap_or_else(|e| e.into_inner());
        profiles.retain(|profile| profile.strong_count() != 0);
        profiles.push(std::sync::Arc::downgrade(roots));
    }

    pub(crate) fn service_profile(models: &Path) -> Result<Option<std::path::PathBuf>, String> {
        let profiles = PROFILES.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = None;
        for roots in profiles.iter().filter_map(std::sync::Weak::upgrade).filter(|r| r.1 == models) {
            if found.as_ref().is_some_and(|old| old != &roots.0) {
                return Err(t!("render-model-changed"));
            }
            found = Some(roots.0.clone());
        }
        Ok(found)
    }

    pub(crate) fn profile_for(root: &Path, library: Option<&Path>, cwd: &Path) -> std::path::PathBuf {
        if library != Some(root) && root.ends_with("models") {
            if let Some(parent) = root.parent() {
                return parent.to_owned();
            }
        }
        cwd.to_owned()
    }

    fn preview(root: &Path, data: Option<&Path>, id: &str, clone: bool) -> Result<Option<super::Binding>, String> {
        let mode = match id {
            supertonic_runtime::ENGINE if data.is_some() => id.to_owned(),
            qwen_tts::ENGINE_STRESS => format!("qwen-base-ru:{}", models::qwen_quant(root)),
            qwen_tts::ENGINE => {
                let role = if clone { "base" } else { "custom" };
                format!("qwen-{role}:{}", models::qwen_quant(root))
            }
            _ => return Ok(None),
        };
        if PREPARED.with_borrow(Option::is_some) {
            return super::Binding::current(root, &mode).map(Some);
        }
        // An overridden library is independent of the service's tools and CUDA root.
        let data = match data {
            Some(data) => data.to_owned(),
            None => {
                if let Some(profile) = service_profile(root)? {
                    profile
                } else if let Some(dir) = std::env::var_os("SPEECH_STUDIO_ROOT").filter(|s| !s.is_empty()) {
                    dir.into()
                } else {
                    let library = std::env::var_os("SPEECH_STUDIO_MODELS_ROOT").map(std::path::PathBuf::from);
                    profile_for(root, library.as_deref(), &std::env::current_dir().map_err(|e| e.to_string())?)
                }
            }
        };
        let plan = crate::app::SynthesisPlan::preview(&data, root, mode)?;
        Ok(Some(super::Binding { data, models: root.into(), plan }))
    }

    #[derive(Clone, Debug)]
    pub(crate) struct RenderSnapshot(HostSnapshot, Option<super::Binding>);

    impl std::ops::Deref for RenderSnapshot {
        type Target = HostSnapshot;
        fn deref(&self) -> &Self::Target { &self.0 }
    }

    impl RenderSnapshot {
        pub(crate) fn capture(root: &Path, id: &str, preset: Option<String>) -> Result<Option<Self>, String> {
            // Supertonic needs the data root, supplied only at synthesis.
            if id == supertonic_runtime::ENGINE {
                return Ok(None);
            }
            Self::capture_for_render(root, id, preset)
        }

        pub(crate) fn capture_for_render(root: &Path, id: &str, preset: Option<String>) -> Result<Option<Self>, String> {
            let binding = preview(root, None, id, preset.is_none())?;
            let capture = || HostSnapshot::capture(root, id, preset);
            let snapshot = match &binding {
                Some(expected) => expected.run(capture)?,
                None => capture()?,
            };
            Ok(snapshot.map(|raw| Self(raw, binding)))
        }

        pub(crate) fn bind(&self, data: &Path, id: &str, preset: Option<&str>) -> Result<Tts, String> {
            let bind = || self.0.bind(data, id, preset);
            match &self.1 {
                Some(binding) => binding.acquire(bind),
                None => bind(),
            }
        }
    }

    pub fn qwen(root: &Path, clone: bool, stress: bool) -> Result<Tts, String> {
        let id = if stress { qwen_tts::ENGINE_STRESS } else { qwen_tts::ENGINE };
        let binding = preview(root, None, id, clone)?.ok_or_else(|| t!("render-model-changed"))?;
        binding.acquire(|| super::tts_host::load_qwen(root, clone, stress))
    }

    pub fn supertonic(data: &std::path::Path, models: &std::path::Path) -> Result<Tts, String> {
        let binding = preview(models, Some(data), supertonic_runtime::ENGINE, false)?
            .ok_or_else(|| t!("render-model-changed"))?;
        let engine = binding.acquire(|| super::tts_host::load_supertonic(data, models))?;
        binding.check()?;
        Ok(engine)
    }
}

pub(crate) mod supertonic {
    pub(crate) use super::supertonic_runtime::*;

    pub struct Model(super::supertonic_runtime::Model, std::sync::Arc<super::Binding>);

    impl std::ops::Deref for Model {
        type Target = super::supertonic_runtime::Model;
        fn deref(&self) -> &Self::Target { &self.0 }
    }

    impl Model {
        pub fn load(data: &std::path::Path, models: &std::path::Path) -> Result<Self, String> {
            let binding = super::Binding::current(models, ENGINE)?;
            checked_load(models, || {
                let model = super::supertonic_runtime::Model::load(data, models)?;
                Ok((model.backend(), Self(model, binding.resident())))
            })
        }

        pub fn speak(&self, text: &str, lang: &str, voice: &str, steps: u32, speed: f64, seed: u64) -> Result<Vec<f32>, String> {
            self.1.infer(|| self.0.speak(text, lang, voice, steps, speed, seed))
        }
    }

    pub(crate) fn checked_load<T>(
        models: &std::path::Path, load: impl FnOnce() -> Result<(acpp_server::Backend, T), String>,
    ) -> Result<T, String> {
        let expected = super::check_binding(models, true)?;
        let (backend, model) = load()?;
        // Server startup can wait on another device user. Validate the actual
        // connection as well as the selection, without locking out writers.
        if expected.is_some_and(|build| build.backend() != backend) {
            return Err(t!("render-model-changed"));
        }
        super::check_binding(models, true)?;
        Ok(model)
    }
}
pub(crate) mod voxcpm;
pub(crate) mod vad;

#[cfg(test)]
pub(crate) fn ready_binding_fixture(data: &std::path::Path, key: &str, backend: &str) -> crate::app::SynthesisPlan {
    use std::fs;
    let models = data.join("models");
    fs::create_dir_all(&models).unwrap();
    let mut selection = serde_json::json!({"tts_backend":backend});
    if let Some((_, quant)) = key.split_once(':') {
        selection["qwen_tts_quant"] = serde_json::json!(quant);
    }
    fs::write(models.join("active.json"), selection.to_string()).unwrap();
    let manifest = crate::setup::manifest();
    let plan = || crate::app::SynthesisPlan::targets(data, &models, &[key.to_owned()]).unwrap().pop().unwrap();
    for part in plan().parts {
        let Some(rel) = part.dest_rel else { continue };
        let component = manifest.iter().find(|c| c.id == part.component_id).unwrap();
        let pin = component.files.iter().find(|f| f.dest_rel == rel).unwrap();
        let sized = |name: &str, size: u64| {
            let path = data.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::File::create(path).unwrap().set_len(size).unwrap();
            #[cfg(unix)]
            if name.starts_with("tools/") {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(data.join(name), fs::Permissions::from_mode(0o755)).unwrap();
            }
            serde_json::json!({"path":name,"size":size})
        };
        let files = if pin.extract == speech_setup::Extract::None {
            vec![sized(rel, pin.size)]
        } else {
            component.markers.iter().filter(|m| speech_setup::archive_marker_owner(component, m) == Some(rel))
                .map(|m| sized(m.rel, m.expect.max(1))).collect()
        };
        if pin.extract != speech_setup::Extract::None || rel.starts_with("tools/") || rel.ends_with(".dll") || rel.ends_with(".so") {
            let digests: std::collections::BTreeMap<_, _> = files.iter()
                .map(|entry| (entry["path"].as_str().unwrap(), pin.sha256)).collect();
            fs::write(data.join(format!("{rel}.json")), serde_json::json!({
                "url":pin.url, "sha256":pin.sha256, "files":files, "digests":digests
            }).to_string()).unwrap();
        }
    }
    let mut ready = plan();
    let addresses: Vec<_> = ready.parts.iter().filter_map(|part|
        part.dest_rel.map(|rel| (part.component_id, rel))).collect();
    let transfer = speech_setup::TransferPlan::addressed(data, &models, manifest.clone(), &addresses).unwrap();
    ready.capture_files(&transfer).unwrap();
    assert!(ready.reason.is_none() && ready.parts.iter().all(|p| !p.missing), "{ready:?}");
    ready
}

/// Движки для окна: у Higgs, Drama 3, Supertonic, Audio8 и Qwen3-TTS — почему они здесь не пойдут (видеокарта или
/// нескачанные файлы).
pub fn for_window(models_root: &std::path::Path) -> Vec<Engine> {
    window_with_models(models_root, crate::engines::audio8::installed(models_root),
        speech_engines::voxcpm::installed(models_root)).0
}

pub(crate) fn for_window_at(repo: &std::path::Path, models_root: &std::path::Path) -> Vec<Engine> {
    window_snapshot(repo, models_root).0
}

#[derive(serde::Serialize)]
pub(crate) struct QwenVoiceModes {
    presets: bool,
    library: bool,
}

pub(crate) fn window_snapshot(repo: &std::path::Path, models_root: &std::path::Path) -> (Vec<Engine>, QwenVoiceModes) {
    let mut window = window_with_models(models_root,
        crate::engines::audio8::resolved(repo, models_root).is_ok_and(|p| p.is_file()),
        voxcpm::available(repo, models_root));
    #[cfg(speech_profile = "index_tail")]
    if let Some(engine) = window.0.iter_mut().find(|e| e.id == profiles::INDEX_MODEL) {
        let ready = crate::components::capabilities::index_ready(repo, models_root);
        if ready { engine.unavailable = None; }
    }
    window
}

fn window_with_models(models_root: &std::path::Path, audio8_ready: bool, vox_ready: bool) -> (Vec<Engine>, QwenVoiceModes) {
    let quant = models::qwen_quant(models_root);
    let modes = QwenVoiceModes {
        presets: qwen_tts::installed(models_root, &quant, false, false),
        library: qwen_tts::installed(models_root, &quant, true, false),
    };
    let mut all = all();
    for e in all.iter_mut() {
        if e.id == acpp::HIGGS {
            e.unavailable = tts_host::higgs_unavailable(models_root);
        } else if e.id == crate::engines::models::DRAMA_TTS {
            e.unavailable = crate::engines::models::drama_unavailable(models_root).or_else(|| (!crate::engines::models::drama_installed(models_root)).then(|| t!("render-drama-missing")));
        } else if e.id == crate::engines::supertonic::ENGINE && !crate::engines::supertonic::installed(models_root) {
            e.unavailable = Some(t!("render-supertonic-missing"));
        } else if e.id == speech_engines::catalog::MAT3 {
            e.unavailable = acpp::mat3::Identity::capture(models_root).err();
        } else if e.id == crate::engines::audio8::ENGINE && !audio8_ready {
            e.unavailable = Some(t!("render-audio8-missing"));
        } else if e.id == "index_tts2" {
            e.unavailable = Some(t!("audio-tools-missing", model = "IndexTTS2".to_string()));
        } else if e.id == speech_engines::voxcpm::ENGINE && !vox_ready {
            e.unavailable = Some(t!("render-voxcpm-missing"));
        } else if e.id == qwen_tts::ENGINE && !modes.presets && !modes.library {
            e.unavailable = Some(t!("render-qwen-missing"));
        } else if e.id == qwen_tts::ENGINE_STRESS && !qwen_tts::installed(models_root, &quant, true, true) {
            e.unavailable = Some(t!("render-qwen-stress-missing"));
        }
    }
    (all, modes)
}

/// Рекомендуемые дефолты движка для повтора: `params` с температурой, top_k и top_p из его `ParamSpec`-дефолтов
/// (остальное — как у пользователя). После дефектного дубля `synth` повторяет на них, потому что на совсем низкой
/// температуре движок уходит за конец фразы.
pub fn recommended_sampling(id: &str, params: &tts_host::Params) -> tts_host::Params {
    let specs = get(id).map(|e| e.params).unwrap_or_default();
    let def = |key: &str, fallback: f64| specs.iter().find(|s| s.key == key).map_or(fallback, |s| s.default);
    tts_host::Params {
        temperature: def("temperature", params.temperature),
        top_k: def("top_k", f64::from(params.top_k)).round() as u32,
        top_p: def("top_p", params.top_p),
        ..params.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_spawn_can_precede_synthesis_but_not_survive_a_file_swap() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("server");
        std::fs::write(&path, b"old").unwrap();
        let identity = || speech_setup::opened_identity(&std::fs::File::open(&path).unwrap()).unwrap();
        let before = identity();
        let mut generations = ServerGenerations::new();
        remember_server_spawn(&mut generations, &path, before.clone(), 42).unwrap();
        record_server_generation(&mut generations, path.clone(), identity(), Some("42".into()), false).unwrap();
        std::fs::rename(&path, root.path().join("old")).unwrap();
        std::fs::write(&path, b"new").unwrap();
        assert!(remember_server_spawn(&mut generations, &path, before, 43).is_err());
        assert!(record_server_generation(&mut generations, path.clone(), identity(), Some("43".into()), false).is_err());
    }

    #[test]
    fn a_live_server_cannot_adopt_a_replaced_executable() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("server");
        let identity = || speech_setup::opened_identity(&std::fs::File::open(&path).unwrap()).unwrap();
        std::fs::write(&path, b"old").unwrap();
        let mut generations = std::collections::HashMap::new();
        let pid = || Some("123".to_owned());
        assert!(record_server_generation(&mut generations, path.clone(), identity(), pid(), false).is_err());
        record_server_generation(&mut generations, path.clone(), identity(), None, false).unwrap();
        record_server_generation(&mut generations, path.clone(), identity(), pid(), true).unwrap();
        record_server_generation(&mut generations, path.clone(), identity(), pid(), false).unwrap();
        assert!(record_server_generation(&mut generations, path.clone(), identity(), Some("456".into()), false).is_err());
        std::fs::rename(&path, root.path().join("previous")).unwrap();
        std::fs::write(&path, b"new").unwrap();
        assert!(record_server_generation(&mut generations, path.clone(), identity(), pid(), false).unwrap_err().contains("restart"));
        record_server_generation(&mut generations, path.clone(), identity(), None, false).unwrap();
    }

    #[test]
    fn higgs_reads_russian_but_not_japanese() {
        let h = higgs();
        assert_eq!(h.languages.len(), 100);
        assert!(supports(&h, "ru") && supports(&h, "auto") && !supports(&h, "ja"));
    }

    #[test]
    fn audio8_needs_a_library_voice_in_this_engine_build() {
        assert!(get(audio8::ENGINE).expect("audio8 is in the catalogue").needs_voice);
        assert!(all().iter().find(|e| e.id == audio8::ENGINE).expect("audio8 is in all()").needs_voice);
    }
}
