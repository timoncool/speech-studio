//! Модель озвучки на весь процесс — Higgs Audio или Drama 3, одна на видеокарте: загрузка при первом синтезе,
//! выгрузка по команде (перед другой тяжёлой моделью). Синтез — в отдельном потоке под сторожем: отмена задачи и
//! таймаут доходят до движка, зависший вызов DLL называется прямо. У Higgs нет своего потолка длины, поэтому
//! `max_tokens` считается по ожидаемой длине фразы; дефектный дубль (разнос, обрыв, тишина, гул) повторяется
//! с другой температурой, потому что сид движок может не учитывать.

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use acpp_server::Backend;
use acpp_server::asset::Build;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engines::acpp::{PendingUnloads, UnloadPool, Unloading, PENDING_UNLOADS};
use crate::engines::{acpp, drama_abi, models, qwen_tts};
use acpp::mat3;
pub(crate) use super::prepared_host::*;
use crate::jobs::ENGINE_STUCK;

#[cfg(test)]
mod device_tests;

use super::qwen_runtime::NativeDevice;

#[derive(Clone, Debug, PartialEq)]
enum Destination {
    Server(acpp::VoicePlacement),
    Native(NativeDevice),
}

impl Destination {
    fn capture(root: &Path, build: Build, talker: Talker, quant: &str) -> Result<Self, String> {
        let (model, unit) = match talker {
            Talker::Higgs => (acpp::HIGGS, match quant {
                "q8_0" => "higgs",
                "q6_k" => "higgs-q6_k",
                "q4_k_m" => "higgs-q4_k_m",
                _ => "",
            }),
            Talker::Qwen { clone: true, stress } => (
                if stress { qwen_tts::ENGINE_STRESS } else { qwen_tts::ENGINE },
                if quant == "Q8_0" { "qwen3-tts-q8_0" } else { qwen_tts::ENGINE },
            ),
            _ => return NativeDevice::capture(root, build).map(Self::Native),
        };
        acpp::VoicePlacement::capture(root, build, model, unit).map(Self::Server)
    }
}

const GUARD_GRACE_SECS: u64 = 20;
const GUARD_POLL: Duration = Duration::from_millis(200);
/// Extra time for lazy weight loading, once per cold attempt.
const WEIGHTS_LOAD_SECS: u64 = 120;
/// Higgs v3 in audio.cpp counts `max_tokens` in codec frames of 40 ms (model_specs/higgs_audio_tts.json).
const FRAMES_PER_SEC: f64 = 25.0;
/// Frames the delay of the codebooks adds after the last sound.
const CODEBOOK_DELAY: u32 = 8;
/// Движок принимает сид как небольшое беззнаковое целое.
pub const SEED_RANGE: u64 = 1 << 31;

/// Модель на видеокарте: одна на процесс — Higgs или Drama 3 (Drama 3 занимает почти всю карту 24 ГБ).
#[derive(Clone)]
pub struct Tts(Arc<Resident<Voice>>, Option<(VersionedSnapshot, Arc<acpp::HiggsRender>)>);

enum Voice {
    Higgs(crate::engines::acpp::Higgs),
    Drama(drama::DramaEngine),
    Supertonic(crate::engines::supertonic::Model),
    Qwen(crate::engines::qwen_tts::Engine),
    Audio8(crate::engines::audio8::Model),
    #[cfg(speech_profile = "index_tail")]
    IndexTail(super::profiles::IndexModel),
    Mat3(mat3::Model),
    Voxcpm(crate::engines::voxcpm::Model),
}

impl Tts {
    /// Stops an engine whose request can be cancelled: the guard waits for the call to return, and a phrase waiting for
    /// the audio.cpp gate must not sit there until the guard gives up on it.
    fn cancel(&self) {
        match &self.0.engine {
            Voice::Higgs(e) => e.cancel(),
            Voice::Drama(e) => e.cancel(),
            Voice::Supertonic(e) => e.cancel(),
            Voice::Qwen(e) => e.cancel(),
            Voice::Audio8(e) => e.cancel(),
            #[cfg(speech_profile = "index_tail")]
            Voice::IndexTail(e) => e.cancel(),
            Voice::Mat3(e) => e.cancel(),
            Voice::Voxcpm(e) => e.cancel(),
        }
    }

    fn name(&self) -> &'static str {
        match &self.0.engine {
            Voice::Higgs(_) => "Higgs Audio v3",
            Voice::Drama(_) => "Drama 3",
            Voice::Supertonic(_) => "Supertonic 3",
            Voice::Qwen(_) => "Qwen3-TTS",
            Voice::Audio8(_) => "Audio8 TTS",
            #[cfg(speech_profile = "index_tail")]
            Voice::IndexTail(_) => "IndexTTS2",
            Voice::Mat3(_) => "Mat-TTS v3",
            Voice::Voxcpm(_) => "VoxCPM2",
        }
    }
}

struct Resident<T> {
    // Field order matters: the last owner drops the engine (registering its deferred unload) before the reservation.
    engine: T,
    key: HostKey,
    backend: Backend,
    warm: Mutex<Option<Warm>>,
    gate: OperationGate,
    retired: OnceLock<Unloading>,
}

impl<T> Resident<T> {
    fn attempt(&self, base: Duration) -> Attempt {
        let previous = self.warm.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Attempt::new(base, previous)
    }

    fn completed(&self, attempt: &Attempt) {
        let server = attempt.server.lock().unwrap_or_else(|p| p.into_inner());
        let warm = server.clone().map_or(Warm::Local, Warm::Server);
        *self.warm.lock().unwrap_or_else(|p| p.into_inner()) = Some(warm);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Talker {
    Higgs,
    Qwen { clone: bool, stress: bool },
    Design,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Model {
    root: PathBuf,
    talker: Talker,
    quant: String,
    physical_higgs: Option<PathBuf>,
    weights: Vec<speech_setup::FileIdentity>,
    path: PathBuf,
    generation: Option<String>,
    build: Build,
    destination: Destination,
}

fn revision(path: &Path) -> Result<speech_setup::FileIdentity, String> {
    std::fs::File::open(path).and_then(|file| speech_setup::opened_identity(&file))
        .map_err(|_| t!("render-model-changed"))
}

fn installed_higgs(root: &Path, settings: &Value) -> Result<(PathBuf, String), String> {
    let (dir, quant) = models::resolve_tts(root, settings);
    // Discovery can pick a neighbour, but an explicitly requested quant must exist.
    if std::env::var_os("SPEECH_STUDIO_HIGGS_MODEL").is_none() {
        if let Some(requested) = settings.get("tts").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            if requested != quant {
                let missing = root.join(format!("higgs-{requested}/{requested}.gguf"));
                return Err(t!("render-higgs-model-missing", path = missing.display().to_string()));
            }
        }
    }
    let path = dir.join(format!("{quant}.gguf"));
    if !path.is_file() {
        return Err(t!("render-higgs-model-missing", path = path.display().to_string()));
    }
    Ok((path, quant))
}

pub(super) fn custom_higgs_status(settings: &Value) -> Option<String> {
    blocking_higgs_read(|| {
        if let Some(error) = models::custom_higgs::status(settings) {
            return Some(error);
        }
        let path = settings.get("higgs_model")?.as_str()?;
        if path == "none" {
            return None;
        }
        observe_higgs(path).err()
    })
}

fn observe_higgs(path: &str) -> Result<Arc<acpp::HiggsWatch>, String> {
    acpp::HiggsWatch::new(Path::new(path))
        .map_err(|_| t!("render-higgs-model-custom-missing", path = path.to_owned()))
}

pub(super) fn higgs_unavailable(root: &Path) -> Option<String> {
    let Ok(settings) = models::try_load_selection(root) else {
        return Some(t!("render-higgs-model-custom-missing", path = "active.json".to_owned()));
    };
    if settings.get("higgs_model").is_some_and(|v| v != "none") {
        custom_higgs_status(&settings)
    } else {
        installed_higgs(root, &settings).err()
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static HIGGS_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn read_higgs_source(root: &Path) -> Result<(PathBuf, String), String> {
    #[cfg(test)]
    HIGGS_READS.set(HIGGS_READS.get() + 1);
    blocking_higgs_read(|| models::higgs_source(root))
}

fn read_observed_source(watch: &acpp::HiggsWatch, directory: &Path) -> Result<(PathBuf, String), String> {
    #[cfg(test)]
    HIGGS_READS.set(HIGGS_READS.get() + 1);
    blocking_higgs_read(|| watch.read_source(directory))
}

fn blocking_higgs_read<T>(read: impl FnOnce() -> T) -> T {
    // Synchronous preflight can run inside an axum task. Hand its scheduler
    // core back to Tokio while hashing, without losing the task's key cache.
    if tokio::runtime::Handle::try_current().is_ok_and(|runtime| {
        matches!(runtime.runtime_flavor(), tokio::runtime::RuntimeFlavor::MultiThread)
    }) {
        tokio::task::block_in_place(read)
    } else {
        read()
    }
}

impl Model {
    pub(super) fn selected_higgs(root: &Path) -> Result<Self, String> {
        Self::read(root, Talker::Higgs)
    }

    pub(super) fn higgs_entry(&self) -> (&Path, Option<&str>) {
        match &self.physical_higgs {
            Some(path) => (path, Some(&self.quant)),
            None => (&self.path, None),
        }
    }

    pub(super) fn matches_directory(&self, directory: &Path) -> Result<bool, String> {
        let selected = self.path.parent().ok_or_else(|| t!("render-model-changed"))?;
        Ok(self.physical_higgs.as_deref().and_then(Path::parent) == Some(directory)
            && selected.canonicalize().map_err(|_| t!("render-model-changed"))? == directory)
    }

    pub(super) fn build(&self) -> Build {
        self.build
    }

    fn read(root: &Path, talker: Talker) -> Result<Self, String> {
        Self::read_observed(root, talker, None)
    }

    fn read_observed(root: &Path, talker: Talker, watch: Option<&Arc<acpp::HiggsWatch>>) -> Result<Self, String> {
        // The digest can take seconds. Only reconcile the selection under the writer lock.
        let source = if talker == Talker::Higgs {
            let selection = models::try_load_selection(root).map_err(|_| t!("render-model-changed"))?;
            let (path, quant) = if let Some(watch) = watch {
                let directory = selection.get("higgs_model").and_then(Value::as_str)
                    .ok_or_else(|| t!("render-model-changed"))?;
                // Once a render has selected a custom directory, losing an
                // input is a conflict, not a superseding project edit.
                capture_higgs_source(root, Path::new(directory), watch).map_err(|error| {
                    tracing::warn!("Higgs capture failed: {error}");
                    t!("render-model-changed")
                })?
            } else {
                read_higgs_source(root)?
            };
            // The lazy loader must never resolve a user-controlled junction again.
            let physical = if selection.get("higgs_model").is_some_and(|v| v != "none") {
                let parent = path.parent().ok_or_else(|| t!("render-model-changed"))?;
                let name = path.file_name().ok_or_else(|| t!("render-model-changed"))?;
                let directory = match watch {
                    Some(watch) => watch.physical_dir().to_owned(),
                    None => parent.canonicalize().map_err(|_| t!("render-model-changed"))?,
                };
                Some(directory.join(name))
            } else {
                None
            };
            Some((selection, path, quant, physical))
        } else {
            None
        };
        let _selection = models::selection_writes();
        let settings = models::try_load_selection(root).map_err(|_| t!("render-model-changed"))?;
        let choice = models::server_choice(root, "tts_backend");
        let (quant, path, build, physical_higgs) = match talker {
            Talker::Higgs => {
                let (before, path, quant, physical) = source.expect("Higgs source");
                if before.get("higgs_model") != settings.get("higgs_model") {
                    return Err(t!("render-model-changed"));
                }
                let custom = settings.get("higgs_model").and_then(Value::as_str).filter(|s| *s != "none");
                if let Some(dir) = custom {
                    if path.parent() != Some(Path::new(dir)) {
                        return Err(t!("render-model-changed"));
                    }
                } else {
                    let (installed, selected) = installed_higgs(root, &settings)?;
                    if settings.get("higgs_model").is_some_and(|v| v != "none")
                        || selected != quant || path != installed
                    {
                        return Err(t!("render-model-changed"));
                    }
                }
                (quant, path, acpp::build_for(choice)?, physical)
            }
            Talker::Qwen { .. } | Talker::Design => {
                let quant = models::qwen_quant(root);
                if settings.get("qwen_tts_quant").is_some_and(|v| v.as_str() != Some(quant.as_str())) {
                    return Err(t!("render-model-changed"));
                }
                let build = qwen_tts::build(root)?;
                if acpp::build_for(choice)? != build {
                    return Err(t!("render-model-changed"));
                }
                let path = match talker {
                    Talker::Qwen { clone, stress } => {
                        if !qwen_tts::installed(root, &quant, clone, stress) {
                            return Err(match (clone, stress) {
                                (_, true) => t!("render-qwen-stress-missing"),
                                (true, false) => t!("render-qwen-clone-missing"),
                                (false, false) => t!("render-qwen-missing"),
                            });
                        }
                        qwen_tts::talker(root, &quant, clone).ok_or_else(|| t!("render-model-changed"))?
                    }
                    Talker::Design => {
                        if !qwen_tts::design_installed(root, &quant) {
                            return Err(t!("voice-design-missing"));
                        }
                        qwen_tts::design_talker(root, &quant)
                    }
                    Talker::Higgs => unreachable!(),
                };
                (quant, path, build, None)
            }
        };
        let mut weights = Vec::new();
        // External Higgs already has a content digest and a directory observer.
        if physical_higgs.is_none() && !matches!(talker, Talker::Qwen { clone: true, .. }) {
            weights.push(revision(&path)?);
        }
        let mut generation = None;
        if talker != Talker::Higgs {
            let role = match talker {
                Talker::Qwen { clone: true, .. } => "base",
                Talker::Qwen { clone: false, .. } => "custom_voice",
                Talker::Design => "voice_design",
                Talker::Higgs => unreachable!(),
            };
            let pinned = super::qwen_runtime::talker_generation(&quant, &path, role)?;
            let dir = qwen_tts::dir(pinned.as_ref().map_or(root, |(library, _)| library.as_path()));
            if let Some((_, lease)) = pinned {
                generation = Some(lease.generation().to_owned());
                weights.push(revision(&dir.join(path.file_name().ok_or_else(|| t!("render-model-changed"))?))?);
            } else if matches!(talker, Talker::Qwen { clone: true, .. }) {
                weights.push(revision(&path)?);
            }
            weights.push(revision(&dir.join(qwen_tts::CODEC))?);
            if matches!(talker, Talker::Qwen { stress: true, .. }) {
                let adapter = match super::qwen_runtime::stress_generation(root)? {
                    Some((path, lease)) => {
                        generation = Some(format!("{}:{}", generation.as_deref().unwrap_or("legacy"), lease.generation()));
                        path
                    }
                    None => qwen_tts::dir(root).join(qwen_tts::STRESS_LORA),
                };
                weights.push(revision(&adapter)?);
            }
        }
        let destination = Destination::capture(root, build, talker, &quant)?;
        if let Destination::Native(device) = &destination {
            for file in device.modules() {
                weights.push(revision(&qwen_tts::dir(root).join(file))?);
            }
        }
        Ok(Self { root: root.into(), talker, quant, physical_higgs, weights, path, generation, build, destination })
    }

    pub(super) fn check_selection(&self) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        let _held = models::selection_writes();
        let settings = models::try_load_selection(&self.root).map_err(|_| t!("render-model-changed"))?;
        let same_source = if self.physical_higgs.is_some() {
            settings.get("higgs_model").and_then(Value::as_str).map(Path::new) == self.path.parent()
        } else {
            settings.get("higgs_model").is_none_or(|v| v == "none")
                && installed_higgs(&self.root, &settings).is_ok_and(|(path, quant)| path == self.path && quant == self.quant)
        };
        if !same_source || acpp::build_for(models::server_choice(&self.root, "tts_backend")).ok() != Some(self.build)
            || Destination::capture(&self.root, self.build, self.talker, &self.quant)? != self.destination
            || (self.physical_higgs.is_none() && self.weights.first() != Some(&revision(&self.path)?))
        {
            return Err(t!("render-model-changed"));
        }
        Ok(())
    }

    pub(super) fn check(&self) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        if Self::read(&self.root, self.talker).as_ref() != Ok(self) {
            return Err(t!("render-model-changed"));
        }
        Ok(())
    }

    fn bind<T>(&self, host: &Mutex<Option<Slot<T>>>, pending: &PendingUnloads, load: impl FnOnce() -> Result<T, String>) -> Result<Arc<Resident<T>>, String> {
        self.bind_watched(host, pending, None, load)
    }

    fn bind_watched<T>(&self, host: &Mutex<Option<Slot<T>>>, pending: &PendingUnloads, watch: Option<&Arc<acpp::HiggsWatch>>, load: impl FnOnce() -> Result<T, String>) -> Result<Arc<Resident<T>>, String> {
        let key = HostKey::Model(self.clone());
        let backend = self.build.backend();
        let cached = watch.and_then(|_| {
            let slot = host.lock().unwrap_or_else(|p| p.into_inner());
            slot.as_ref().filter(|slot| slot.current.key == key && slot.current.backend == backend)
                .map(|slot| slot.current.clone())
        });
        let resident = if let Some(cached) = cached {
            cached
        } else {
            load_or_reuse(host, key, backend, pending, || {
                if let Some(watch) = watch {
                    self.check_watched(watch)
                } else {
                    self.check()
                }
            }, load)?
        };
        if let Err(error) = self.admit_watched(&resident, watch.map(Arc::as_ref)) {
            if watch.is_some() && error == t!("render-model-changed") {
                retire_if_current(host, &resident);
            }
            return Err(error);
        }
        if let Some(watch) = watch {
            let mut slot = host.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(slot) = slot.as_mut().filter(|slot| Arc::ptr_eq(&slot.current, &resident)) {
                slot.higgs_watch = Some(watch.clone());
            }
        }
        Ok(resident)
    }

    fn check_watched(&self, watch: &acpp::HiggsWatch) -> Result<(), String> {
        self.check_selection()?;
        if !watch.unchanged(self)? {
            return Err(t!("render-model-changed"));
        }
        // A shared-input comparison can outlive the selection it validated.
        self.check_selection()
    }

    fn admit_watched<T>(&self, resident: &Resident<T>, watch: Option<&acpp::HiggsWatch>) -> Result<(), String> {
        if let Some(watch) = watch {
            self.check_watched(watch)?;
            return self.check_resident(resident);
        }
        self.admit(resident)
    }

    fn admit<T>(&self, resident: &Resident<T>) -> Result<(), String> {
        self.check()?;
        self.check_resident(resident)
    }

    fn check_resident<T>(&self, resident: &Resident<T>) -> Result<(), String> {
        if !matches!(&resident.key, HostKey::Model(model) if model == self)
            || resident.backend != self.build.backend() || resident.retired.get().is_some()
        {
            return Err(t!("render-model-changed"));
        }
        Ok(())
    }

    fn tag(&self) -> String {
        let id = match self.talker {
            Talker::Higgs => acpp::HIGGS,
            Talker::Qwen { stress: true, .. } => qwen_tts::ENGINE_STRESS,
            _ => qwen_tts::ENGINE,
        };
        format!("{id}:{}", self.quant)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum HostSnapshot {
    Versioned(VersionedSnapshot),
    Mat3(mat3::Identity),
    Fixed { root: PathBuf, engine: &'static str, preset: Option<String>, profile: OnceLock<String>,
        selection: OnceLock<super::profiles::ProfileSelection>, session: OnceLock<super::profiles::synthesis::Session> },
}

// Same cache identity as speech::jobs::engine_tag. These local engines
// have no selectable quant and need no access to the Higgs selection.
fn fixed_tag(engine: &str) -> String {
    match engine {
        #[cfg(speech_profile = "neutts")]
        super::profiles::synthesis::NEUTTS => format!("{engine}:q8_0"),
        crate::engines::supertonic::ENGINE => format!("{engine}:int8"),
        crate::engines::audio8::ENGINE => format!("{engine}:q8_0"),
        _ => engine.to_owned(),
    }
}

impl HostSnapshot {
    #[cfg(test)]
    fn into_versioned(self) -> VersionedSnapshot {
        let Self::Versioned(snapshot) = self else { panic!("expected a selectable model") };
        snapshot
    }

    pub(crate) fn capture(root: &Path, id: &str, preset: Option<String>) -> Result<Option<Self>, String> {
        if id == mat3::MAT {
            if preset.is_some() { return Err("unsupported_mode".into()); }
            return mat3::Identity::capture(root).map(Self::Mat3).map(Some);
        }
        let engine = match id {
            #[cfg(speech_profile = "neutts")]
            super::profiles::synthesis::NEUTTS => super::profiles::synthesis::NEUTTS,
            crate::engines::supertonic::ENGINE => crate::engines::supertonic::ENGINE,
            crate::engines::audio8::ENGINE => crate::engines::audio8::ENGINE,
            #[cfg(speech_profile = "index_tail")]
            super::profiles::INDEX_MODEL => super::profiles::INDEX_MODEL,
            models::DRAMA_TTS => models::DRAMA_TTS,
            #[cfg(speech_profile = "drama_nv")]
            super::profiles::DRAMA_NV => super::profiles::DRAMA_NV,
            _ => return VersionedSnapshot::capture(root, id, preset).map(|s| s.map(Self::Versioned)),
        };
        Ok(Some(Self::Fixed { root: root.into(), engine, preset, profile: OnceLock::new(),
            selection: OnceLock::new(), session: OnceLock::new() }))
    }

    pub(crate) fn select_profile(&self, selection: &super::profiles::ProfileSelection) -> Result<(), String> {
        let Self::Fixed { engine, profile, selection: saved, .. } = self else {
            return Err("unsupported_mode".into());
        };
        super::profiles::slots::speech_slug(selection.checked(Some(engine))?)?;
        profile.set(selection.model_key(engine)?).map_err(|_| t!("render-model-changed"))?;
        saved.set(selection.clone()).map_err(|_| t!("render-model-changed"))?;
        Ok(())
    }

    pub(crate) fn prepare_profile(&self, repo: &Path, requested: &super::profiles::ProfileSelection) -> Result<String, String> {
        let Self::Fixed { root, engine, session, selection, .. } = self else { return Err("unsupported_mode".into()) };
        if selection.get() != Some(requested) { return Err("route_changed".into()); }
        let current = super::profiles::synthesis::Session::capture(repo, root, engine, requested)?;
        let bound = session.get_or_init(|| current.clone());
        if bound != &current { return Err("generation_changed".into()); }
        Ok(bound.generation().to_owned())
    }

    pub(crate) fn tag(&self) -> String {
        match self {
            Self::Versioned(snapshot) => snapshot.tag(),
            Self::Mat3(identity) => identity.tag.clone(),
            Self::Fixed { engine, .. } => fixed_tag(engine),
        }
    }

    pub(crate) fn verify(&self, id: &str, preset: Option<String>, tag: &str) -> Result<(), String> {
        match self {
            Self::Versioned(snapshot) => snapshot.verify(id, preset, tag),
            Self::Mat3(identity) => {
                if id != mat3::MAT || preset.is_some() || tag != identity.tag { return Err("generation_changed".into()); }
                identity.verify()
            }
            Self::Fixed { engine, preset: selected, session, .. } => {
                crate::jobs::check_cancelled()?;
                if let Some(bound) = session.get() { bound.verify()?; }
                if id != *engine || &preset != selected || tag != fixed_tag(engine) {
                    return Err(t!("render-model-changed"));
                }
                Ok(())
            }
        }
    }

    pub(crate) fn bind(&self, repo_root: &Path, id: &str, preset: Option<&str>) -> Result<Tts, String> {
        match self {
            Self::Versioned(snapshot) => snapshot.bind(repo_root, id, preset),

            Self::Mat3(identity) => {
                self.verify(id, preset.map(str::to_owned), &identity.tag)?;
                if identity.repo != repo_root { return Err("generation_changed".into()); }
                load_mat3(identity)
            }
            Self::Fixed { root, selection, session, .. } => {
                self.verify(id, preset.map(str::to_owned), &self.tag())?;
                if let Some(profile) = selection.get().filter(|_| session.get().is_none()) {
                    self.prepare_profile(repo_root, profile)?;
                }
                match id {
                    #[cfg(speech_profile = "neutts")]
                    super::profiles::synthesis::NEUTTS => Err("missing_release".into()),
                    crate::engines::supertonic::ENGINE => supertonic(repo_root, root),
                    crate::engines::audio8::ENGINE => audio8_selected(repo_root, root, session.get().cloned()),
                    #[cfg(speech_profile = "index_tail")]
                    super::profiles::INDEX_MODEL => index_selected(repo_root, root, session.get().cloned().ok_or("profile_required")?),
                    models::DRAMA_TTS => drama(root),
                    #[cfg(speech_profile = "drama_nv")]
                    super::profiles::DRAMA_NV => Err(super::profiles::DRAMA_NV_REASON.into()),
                    _ => Err(t!("render-model-changed")),
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VersionedSnapshot {
    model: Model,
    preset: Option<String>,
    watch: Option<Arc<acpp::HiggsWatch>>,
}

impl VersionedSnapshot {
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn watched_higgs(model: Model, watch: Arc<acpp::HiggsWatch>) -> Self {
        Self { model, preset: None, watch: Some(watch) }
    }

    pub(crate) fn capture(root: &Path, id: &str, preset: Option<String>) -> Result<Option<Self>, String> {
        let talker = match id {
            acpp::HIGGS => Talker::Higgs,
            qwen_tts::ENGINE => Talker::Qwen { clone: preset.is_none(), stress: false },
            qwen_tts::ENGINE_STRESS => Talker::Qwen { clone: true, stress: true },
            _ => return Ok(None),
        };
        // Arm before hashing so there is no unobserved gap between capture
        // and the first request on an already resident server.
        let watch = if talker == Talker::Higgs {
            let settings = models::try_load_selection(root).map_err(|_| t!("render-model-changed"))?;
            settings.get("higgs_model").and_then(Value::as_str)
                .filter(|path| *path != "none" && models::is_selection_value("higgs_model", path))
                .map(|path| acpp::HiggsWatch::new(Path::new(path)))
                .transpose()?
        } else {
            None
        };
        #[cfg(windows)]
        let _pins = watch.as_ref().map(|watch| watch.pin()).transpose()?;
        let model = Model::read_observed(root, talker, watch.as_ref())?;
        if model.physical_higgs.is_some() != watch.is_some() {
            return Err(t!("render-model-changed"));
        }
        if let Some(watch) = &watch {
            if !watch.observed_unchanged(&model)? {
                return Err(t!("render-model-changed"));
            }
        }
        Ok(Some(Self { model, preset, watch }))
    }

    pub(crate) fn tag(&self) -> String {
        self.model.tag()
    }

    pub(crate) fn verify(&self, id: &str, preset: Option<String>, tag: &str) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        if self.model.talker != Talker::Higgs {
            if tag != self.tag() || Self::capture(&self.model.root, id, preset)?
                .is_none_or(|current| current.model != self.model || current.preset != self.preset)
            {
                return Err(t!("render-model-changed"));
            }
            return Ok(());
        }
        if id != acpp::HIGGS || tag != self.tag() || preset != self.preset {
            return Err(t!("render-model-changed"));
        }
        #[cfg(windows)]
        let _pins = self.watch.as_ref().map(|watch| watch.pin()).transpose()?;
        if let Some(watch) = &self.watch {
            // Only observers that prove continuity can skip the content
            // check at publication.
            return self.model.check_watched(watch);
        }
        self.model.check()
    }
}

#[derive(Clone, PartialEq)]
enum HostKey {
    Drama(drama_abi::Identity, NativeDevice),
    Supertonic { repo: PathBuf, root: PathBuf, build: Build, placement: acpp::VoicePlacement },
    Model(Model),
    Mat3(mat3::Identity),
    Audio8 { repo: PathBuf, root: PathBuf, build: Build, weights: speech_setup::FileIdentity,
        profile: Option<super::profiles::synthesis::Session>, placement: acpp::VoicePlacement },
    #[cfg(speech_profile = "index_tail")]
    IndexTail { root: PathBuf, profile: super::profiles::synthesis::Session, placement: acpp::VoicePlacement,
        weights: speech_setup::FileIdentity },
    Other(String),
}

struct Slot<T> {
    pool: Arc<UnloadPool>,
    current: Arc<Resident<T>>,
    higgs_watch: Option<Arc<acpp::HiggsWatch>>,
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        self.current.retired.get_or_init(|| self.pool.register());
    }
}

static HOST: Mutex<Option<Slot<Voice>>> = Mutex::new(None);

// A check job publishes many block keys after make_room has retired the
// voice. Keep only the observed inputs, never the engine or the job itself.
enum KeyOwner<J> {
    Job(Weak<J>),
    Listing(tokio::task::Id),
}

impl<J> PartialEq for KeyOwner<J> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Job(a), Self::Job(b)) => a.ptr_eq(b),
            (Self::Listing(a), Self::Listing(b)) => a == b,
            _ => false,
        }
    }
}

struct JobHiggsKey<J> {
    owner: KeyOwner<J>,
    root: PathBuf,
    directory: PathBuf,
    path: PathBuf,
    version: String,
    watch: Arc<acpp::HiggsWatch>,
}

thread_local! {
    static CHECK_KEY: std::cell::RefCell<Option<JobHiggsKey<crate::jobs::JobCtl>>> = const { std::cell::RefCell::new(None) };
}

fn higgs_key_owner() -> Option<KeyOwner<crate::jobs::JobCtl>> {
    if let Some(job) = crate::jobs::current() {
        Some(KeyOwner::Job(Arc::downgrade(&job)))
    } else {
        tokio::task::try_id().map(KeyOwner::Listing)
    }
}

fn capture_higgs_source(
    root: &Path, directory: &Path, observer: &Arc<acpp::HiggsWatch>,
) -> Result<(PathBuf, String), String> {
    let Some(owner) = higgs_key_owner() else {
        return higgs_key_source(root, &HOST, directory, observer);
    };
    CHECK_KEY.with(|cell| {
        let mut cached = cell.borrow_mut();
        if let Some(key) = cached.as_ref().filter(|key| key.owner == owner && key.root == root) {
            // The attempt must use the source that produced the prepared key.
            // Keep the new observer armed across validation of the old one.
            if key.directory != directory || key.watch.physical_dir() != observer.physical_dir()
                || !blocking_higgs_read(|| key.watch.key_matches(directory, &key.version))?
            {
                return Err(t!("render-model-changed"));
            }
            observer.inherit_evidence(&key.watch);
            return Ok((key.path.clone(), key.version.clone()));
        }
        let (path, version) = higgs_key_source(root, &HOST, directory, observer)?;
        if observer.retain_key() {
            *cached = Some(JobHiggsKey {
                owner, root: root.into(), directory: directory.into(), path: path.clone(),
                version: version.clone(), watch: observer.clone(),
            });
        }
        Ok((path, version))
    })
}

pub(crate) fn higgs_version(root: &Path) -> Result<String, String> {
    let Some(owner) = higgs_key_owner() else {
        return higgs_version_for(root, &HOST);
    };
    CHECK_KEY.with(|cell| {
        let mut cached = cell.take();
        let result = job_higgs_version(root, &HOST, owner, &mut cached, acpp::HiggsWatch::new);
        cell.replace(cached);
        result
    })
}

// Directory observation cannot see Clear or a switch in active.json.
// Reconcile after the last potentially blocking input check on either path.
fn confirm_higgs_key(root: &Path, settings: &Value, version: String) -> Result<String, String> {
    let current = models::try_load_selection(root).map_err(|_| t!("render-model-changed"))?;
    if current.get("higgs_model") != settings.get("higgs_model") {
        return Err(t!("render-model-changed"));
    }
    Ok(version)
}

fn job_higgs_version<T, J>(
    root: &Path, host: &Mutex<Option<Slot<T>>>, owner: KeyOwner<J>, cached: &mut Option<JobHiggsKey<J>>,
    observe: impl FnOnce(&Path) -> Result<Arc<acpp::HiggsWatch>, String>,
) -> Result<String, String> {
    let settings = models::try_load_selection(root).map_err(|_| t!("render-model-changed"))?;
    let Some(directory) = settings.get("higgs_model").and_then(Value::as_str)
        .filter(|path| *path != "none" && models::is_selection_value("higgs_model", path)).map(Path::new)
    else {
        *cached = None;
        // Clear must not touch the retired custom directory, even if
        // the backend still holds its resident.
        return read_higgs_source(root).map(|(_, version)| version);
    };
    if let Some(key) = cached.as_ref() {
        if key.owner == owner && key.root == root && key.directory == directory
            && blocking_higgs_read(|| key.watch.key_matches(directory, &key.version))?
        {
            return confirm_higgs_key(root, &settings, key.version.clone());
        }
    }
    *cached = None;
    let watch = observe(directory)?;
    #[cfg(windows)]
    let _pins = watch.pin()?;
    let (path, version) = higgs_key_source(root, host, directory, &watch)?;
    if path.parent() != Some(directory) || !watch.matches_input_directory(directory)? {
        return Err(t!("render-model-changed"));
    }
    let version = confirm_higgs_key(root, &settings, version)?;
    // A private loader copy protects synthesis, not the current source.
    // A shared mapping may change that source even within this same job.
    if watch.retain_key() {
        *cached = Some(JobHiggsKey {
            owner, root: root.into(), directory: directory.into(), path, version: version.clone(), watch,
        });
    }
    Ok(version)
}

fn higgs_version_for<T>(root: &Path, host: &Mutex<Option<Slot<T>>>) -> Result<String, String> {
    // A synchronous lookup outside a task still needs the same observation
    // guarantees, but must not retain a cache entry across callers.
    job_higgs_version(root, host, KeyOwner::Job(std::sync::Weak::<()>::new()),
        &mut None, acpp::HiggsWatch::new)
}

fn higgs_key_source<T>(
    root: &Path, host: &Mutex<Option<Slot<T>>>, directory: &Path, observer: &acpp::HiggsWatch,
) -> Result<(PathBuf, String), String> {
    // A project edit must not wait for an engine load. Copy the validated
    // identity and observer, never the resident or a file reservation.
    let watched = match host.try_lock() {
        Ok(slot) => slot.as_ref().and_then(|slot| {
            let HostKey::Model(model) = &slot.current.key else { return None };
            let watch = slot.higgs_watch.as_ref()?;
            (model.physical_higgs.is_some() && model.root == root && model.path.parent() == Some(directory)
                && watch.physical_dir() == observer.physical_dir() && watch.can_check_version())
                .then(|| (model.clone(), watch.clone()))
        }),
        Err(std::sync::TryLockError::WouldBlock) => None,
        Err(std::sync::TryLockError::Poisoned(_)) => return Err(t!("render-model-changed")),
    };
    if let Some((model, watch)) = watched {
        match blocking_higgs_read(|| watch.unchanged(&model)) {
            Ok(true) => {
                let settings = models::try_load_selection(root).map_err(|_| t!("render-model-changed"))?;
                if settings.get("higgs_model").and_then(Value::as_str).map(Path::new) == model.path.parent() {
                    observer.inherit_evidence(&watch);
                    return Ok((model.path, model.quant));
                }
            }
            Ok(false) => {}
            Err(error) => tracing::warn!("Higgs key needs a fresh snapshot: {error}"),
        }
    }
    read_observed_source(observer, directory)
}

fn retire_if_current<T>(host: &Mutex<Option<Slot<T>>>, resident: &Arc<Resident<T>>) {
    let mut slot = host.lock().unwrap_or_else(|p| p.into_inner());
    if slot.as_ref().is_some_and(|cached| Arc::ptr_eq(&cached.current, resident)) {
        *slot = None;
    }
}
/// When the voicing model was last taken for a phrase: the idle watcher unloads it after the set minutes.
static LAST_USE: Mutex<Option<Instant>> = Mutex::new(None);
/// A card this small does not hold the voicing model next to recognition or separation.
const SHARED_VRAM: u64 = 12 * 1024 * 1024 * 1024;

fn host() -> std::sync::MutexGuard<'static, Option<Slot<Voice>>> {
    HOST.lock().unwrap_or_else(|p| p.into_inner())
}

thread_local! {
    static OPENING: std::cell::RefCell<Option<acpp::VoicePlacement>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn check_destination(target: Option<&str>, build: Build, plan: Option<uuid::Uuid>) -> Result<(), String> {
    OPENING.with_borrow(|opening| {
        if let Some(expected) = opening {
            return expected.verify(target, build, plan);
        }
        ATTEMPT.with(|slot| {
            if let Some(owner) = slot.get().and_then(|attempt| attempt.owner.as_ref()) {
                let resident = owner.upgrade().ok_or("selection_changed")?;
                if let Some(expected) = resident.key.server() {
                    return expected.verify(target, build, plan);
                }
            }
            Ok(())
        })
    })
}

fn load_or_reuse<T>(
    host: &Mutex<Option<Slot<T>>>, key: HostKey, backend: Backend, pending: &PendingUnloads,
    check: impl Fn() -> Result<(), String>, load: impl FnOnce() -> Result<T, String>,
) -> Result<Arc<Resident<T>>, String> {
    let pool = pending.pool(backend);
    loop {
        check()?;
        let mut slot = host.lock().unwrap_or_else(|p| p.into_inner());
        check()?;
        if let Some(cached) = slot.as_ref() {
            if cached.current.key == key && cached.current.backend == backend {
                return Ok(cached.current.clone());
            }
            if matches!(cached.current.key, HostKey::Drama(..)) && matches!(key, HostKey::Drama(..))
                && Arc::strong_count(&cached.current) > 1
            {
                return Err(format!("{ENGINE_STUCK}: Drama 3 ({})", Operation::Load));
            }
        }
        if !pool.is_idle() {
            drop(slot);
            pool.wait(&check)?;
            continue;
        }
        // Eviction can itself start an unload. Another loader can fill the slot while this one waits.
        if slot.as_ref().is_some_and(|old| !key.stage_before_swap(&old.current.key)) {
            *slot = None;
            continue;
        }
        check()?;
        struct Restore(Option<acpp::VoicePlacement>);
        impl Drop for Restore {
            fn drop(&mut self) { OPENING.replace(self.0.take()); }
        }
        let _restore = Restore(OPENING.replace(key.server().cloned()));
        // A deferred targeted unload may itself need the backend gate taken by the loader.
        if let Some(server) = key.server() { server.wait(&check)?; }
        let engine = load()?;
        if !matches!(key, HostKey::Other(_)) { check()?; }
        let current = Arc::new(Resident {
            engine, key, backend, warm: Mutex::new(None), gate: OperationGate::default(), retired: OnceLock::new(),
        });
        *slot = Some(Slot { pool: pool.clone(), current: current.clone(), higgs_watch: None });
        return Ok(current);
    }
}

fn voice(key: String, backend: Backend, load: impl FnOnce() -> Result<Voice, String>) -> Result<Tts, String> {
    let engine = load_or_reuse(&HOST, HostKey::Other(key), backend, &PENDING_UNLOADS, crate::jobs::check_cancelled, load)?;
    touch();
    Ok(Tts(engine, None))
}

fn touch() {
    *LAST_USE.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
}

/// Whether the voicing model stays while another stage (recognition, separation, the director) asks for its room: the
/// setting `tts_keep_loaded`. Off by default — a card under `SHARED_VRAM` gives the room away.
pub fn keep_loaded(models_root: &Path) -> bool {
    crate::engines::models::load_selection(models_root).get("tts_keep_loaded").and_then(|v| v.as_str()) == Some("1")
}

/// Room for another heavy model (recognition, separation, similarity): on a card under 12 GB the voicing model goes,
/// unless the settings keep it in memory.
pub fn make_room(models_root: &Path) {
    if keep_loaded(models_root) {
        return;
    }
    if crate::engines::hw::total_vram() < SHARED_VRAM {
        unload();
    }
}

/// Unloads the voicing model once it has not been used for `idle`; one voicing a phrase now (its engine held by the
/// synthesis) stays. True when it went.
pub fn unload_if_idle(idle: Duration) -> bool {
    let last = *LAST_USE.lock().unwrap_or_else(|p| p.into_inner());
    if !last.is_some_and(|at| at.elapsed() >= idle) {
        return false;
    }
    let mut slot = host();
    let busy = match slot.as_ref() {
        None => return false,
        Some(cached) => Arc::strong_count(&cached.current) > 1,
    };
    if busy {
        return false;
    }
    *slot = None;
    true
}

/// Watches the voicing model and unloads it after the idle minutes of the setting `tts_idle_unload_min` (0 never).
pub fn watch_idle(models_root: PathBuf) {
    std::thread::Builder::new()
        .name("tts-idle".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(30));
            let minutes = crate::engines::models::load_selection(&models_root).get("tts_idle_unload_min").and_then(|v| v.as_str()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(15);
            if minutes > 0 && unload_if_idle(Duration::from_secs(minutes * 60)) {
                tracing::info!("the voicing model was unloaded after {minutes} min idle");
            }
        })
        .expect("tts idle watcher thread");
}

/// Higgs на сервере audio.cpp в выбранном кванте; другой квант или другая модель озвучки выгружаются.
pub fn higgs(repo_root: &Path, models_root: &Path) -> Result<Tts, String> {
    let snapshot = VersionedSnapshot::capture(models_root, acpp::HIGGS, None)?.expect("Higgs has a render snapshot");
    snapshot.model.higgs(repo_root, snapshot.watch.as_ref())
}

impl Model {
    fn higgs(&self, repo_root: &Path, watch: Option<&Arc<acpp::HiggsWatch>>) -> Result<Tts, String> {
        let engine = self.bind_watched(&HOST, &PENDING_UNLOADS, watch, || self.load_higgs(repo_root))?;
        touch();
        Ok(Tts(engine, None))
    }

    fn load_higgs(&self, repo_root: &Path) -> Result<Voice, String> {
        let e = acpp::Higgs::load_expected(repo_root, &self.root, self.clone())?;
        self.check_higgs_server(&e)?;
        tracing::info!("voicing: Higgs Audio v3 {} on audiocpp_server {:?}", self.path.display(), e.backend());
        Ok(Voice::Higgs(e))
    }

    fn check_higgs_server(&self, voice: &acpp::Higgs) -> Result<(), String> {
        let backend = voice.backend();
        let path = voice.server_path(self)?;
        let config = acpp::instance_config(&voice.server())?;
        let id = acpp::higgs_id(self.higgs_entry().1);
        let Destination::Server(placement) = &self.destination else { return Err("unverified_route".into()) };
        let path = placement.weights.as_deref().unwrap_or(path);
        if backend != self.build.backend() || config.backend != backend ||
            !config.models.iter().any(|m| m.id == id && m.path == path) {
            return Err(t!("render-model-changed"));
        }
        Ok(())
    }
}

/// Строк промпта Drama 3 на одну фразу: реф (~22 кадра на секунду) + текст + сгенерированное.
const DRAMA_MAX_LEN: u32 = 2048;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Operation {
    Load,
    Synth,
    Block { phrase: usize, joined: bool },
    Transfer(usize),
}

impl std::fmt::Display for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load => f.write_str("load"),
            Self::Synth => f.write_str("synth"),
            Self::Block { phrase, .. } => write!(f, "synth phrase #{phrase}"),
            Self::Transfer(number) => write!(f, "transfer #{number}"),
        }
    }
}

// Both the native thread and its watchdog own the same reservation. Neither can admit
// a successor while the other is still speaking, cancelling or retiring this call.
#[derive(Default)]
struct OperationGate(Mutex<Weak<(&'static str, Operation)>>);

impl OperationGate {
    fn available(&self) -> Result<std::sync::MutexGuard<'_, Weak<(&'static str, Operation)>>, String> {
        let active = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(lease) = active.upgrade() {
            let (name, operation) = lease.as_ref();
            return Err(format!("{ENGINE_STUCK}: {name} ({operation})"));
        }
        Ok(active)
    }

    fn reserve(&self, name: &'static str, operation: Operation) -> Result<Arc<(&'static str, Operation)>, String> {
        let mut active = self.available()?;
        let lease = Arc::new((name, operation));
        *active = Arc::downgrade(&lease);
        Ok(lease)
    }
}

static DRAMA_GATE: OperationGate = OperationGate(Mutex::new(Weak::new()));

pub fn drama(models_root: &Path) -> Result<Tts, String> {
    drama_with_mode(models_root, drama_abi::Mode::default())
}

fn acquire_drama<T>(
    host: &Mutex<Option<Slot<T>>>, pending: &PendingUnloads, gate: &OperationGate,
    device: impl FnOnce() -> Result<NativeDevice, String>,
    prepare: impl FnOnce() -> Result<drama_abi::Prepared, String>,
    load: impl FnOnce(&drama_abi::Prepared) -> Result<T, String>,
) -> Result<Arc<Resident<T>>, String> {
    crate::jobs::check_cancelled()?;
    let _lease = gate.reserve("Drama 3", Operation::Load)?;
    let prepared = prepare()?;
    // Устройство разрешаем после квалификации принятой ABI: неподтверждённый рантайм
    // Drama сообщается как drama_runtime_unverified, а не как отсутствие устройства.
    let device = device()?;
    let key = HostKey::Drama(prepared.key.clone(), device);
    let engine = load_or_reuse(host, key, Backend::Cuda, pending, crate::jobs::check_cancelled, || {
        let loaded = load(&prepared)?;
        crate::jobs::check_cancelled()?;
        Ok(loaded)
    })?;
    if let Err(error) = crate::jobs::check_cancelled() {
        retire_if_current(host, &engine);
        return Err(error);
    }
    Ok(engine)
}

fn check_drama_job(mode: drama_abi::Mode) -> Result<(), String> {
    if mode != drama_abi::Mode::default() && !crate::jobs::current().is_some_and(|job| job.probe) {
        return Err("drama_probe_required".into());
    }
    Ok(())
}

pub(crate) fn drama_with_mode(models_root: &Path, mode: drama_abi::Mode) -> Result<Tts, String> {
    check_drama_job(mode)?;
    load_drama(models_root, mode, None)
}

use crate::speech::drama_ipa::{Mode as FixtureMode, Permit};

#[derive(Clone, PartialEq)]
pub(crate) struct FixtureBuild {
    key: drama_abi::Identity,
    pub digest: String,
    pub model_generation: String,
    pub version: String,
}

#[cfg(any(windows, test))]
fn fixture_generation(prepared: &drama_abi::Prepared) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    for name in speech_setup::DRAMA3_FILES.iter().filter_map(|file| file.dest_rel.strip_prefix("models/drama3/")) {
        let file = std::fs::File::open(prepared.key.root.join(models::DRAMA_TTS).join(name))
            .map_err(|_| "drama_runtime_unverified")?;
        files.push((name, speech_setup::opened_identity(&file).map_err(|_| "drama_runtime_unverified")?));
    }
    let bytes = serde_json::to_vec(&files).map_err(|e| e.to_string())?;
    Ok(Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect())
}

impl std::fmt::Debug for FixtureBuild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixtureBuild").field("digest", &self.digest).field("version", &self.version).finish()
    }
}

#[cfg(test)]
thread_local! {
    static MOCK_FIXTURE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn mock_fixture(root: &Path) {
    drama_abi::fixture(root);
    MOCK_FIXTURE.set(Some(root.to_owned()));
}

pub(crate) fn fixture_build(root: &Path, mode: FixtureMode) -> Result<FixtureBuild, String> {
    let mode = drama_abi::Mode {
        ru_ipa_compat: (mode != FixtureMode::Plain).then_some(mode == FixtureMode::Compat),
        zh_pinyin: false,
    };
    #[cfg(test)]
    if MOCK_FIXTURE.with_borrow(|path| path.as_deref() == Some(root)) {
        let prepared = drama_abi::fixture_capture(root, 0, mode)?;
        let model_generation = fixture_generation(&prepared)?;
        let bytes = std::fs::read(models::drama_dll(root)).map_err(|e| e.to_string())?;
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        return Ok(FixtureBuild { key: prepared.key, digest, model_generation, version: "test".into() });
    }
    installed_fixture(root, mode)
}

#[cfg(not(windows))]
fn installed_fixture(_: &Path, _: drama_abi::Mode) -> Result<FixtureBuild, String> {
    Err("unsupported_platform".into())
}

#[cfg(windows)]
fn installed_fixture(root: &Path, mode: drama_abi::Mode) -> Result<FixtureBuild, String> {
    let prepared = drama_abi::Prepared::capture(root, models::drama_vram_limit_mb(root), mode)?;
    let (version, digest) = prepared.probe_identity()?;
    let model_generation = fixture_generation(&prepared)?;
    Ok(FixtureBuild { key: prepared.key, digest, model_generation, version: version.into() })
}

pub(crate) fn bind_fixture(root: &Path, permit: &Permit) -> Result<Tts, String> {
    load_drama(root, permit.build().key.mode, Some(permit.build()))
}

fn load_drama(models_root: &Path, mode: drama_abi::Mode, fixture: Option<&FixtureBuild>) -> Result<Tts, String> {
    let engine = acquire_drama(&HOST, &PENDING_UNLOADS, &DRAMA_GATE, || drama_device(models_root), || {
        if cfg!(windows) && mode == drama_abi::Mode::default() && !models::drama_installed(models_root) {
            return Err(t!("render-drama-missing"));
        }
        let limit = models::drama_vram_limit_mb(models_root);
        let prepared = drama_abi::Prepared::capture(models_root, limit, mode)?;
        if fixture.is_some_and(|build| build.key != prepared.key) {
            return Err(t!("render-model-changed"));
        }
        Ok(prepared)
    }, |prepared| {
        let device = drama_device(models_root)?;
        check_drama_resources(models_root, &device, prepared.key.limit)?;
        let limit = prepared.key.limit;
        let engine = prepared.load(DRAMA_MAX_LEN)?;
        if models::drama_vram_limit_mb(models_root) != limit || drama_device(models_root)? != device {
            return Err(t!("render-model-changed"));
        }
        tracing::info!("voicing: Drama 3 on CUDA, VRAM limit {limit} MB (0: auto)");
        Ok(Voice::Drama(engine))
    })?;
    touch();
    Ok(Tts(engine, None))
}

fn drama_device(root: &Path) -> Result<NativeDevice, String> {
    if !matches!(models::server_choice(root, "tts_backend"), "gpu" | "auto") {
        return Err("unavailable".into());
    }
    let device = NativeDevice::capture(root, Build::Cuda13)?;
    if device.ordinal != 0 { return Err("restart_required".into()); }
    Ok(device)
}

fn drama_budget(total: u64, free: u64, limit_mb: u32, ram: u64) -> Result<(), String> {
    let limit = u64::from(limit_mb) << 20;
    if total < models::DRAMA_MIN_VRAM || free > total || free < u64::from(models::DRAMA_MIN_LIMIT_GB) << 30
        || limit_mb != 0 && limit_mb < models::DRAMA_MIN_LIMIT_GB * 1024 {
        return Err("insufficient_vram".into());
    }
    if (free < models::DRAMA_FULL_VRAM || limit != 0 && limit < models::DRAMA_FULL_VRAM)
        && ram < models::DRAMA_MIN_RAM {
        return Err("insufficient_ram".into());
    }
    Ok(())
}

fn check_drama_resources(models_root: &Path, expected: &NativeDevice, limit: u32) -> Result<(), String> {
    if !crate::engines::models::drama_installed(models_root) {
        return Err(t!("render-drama-missing"));
    }
    if drama_device(models_root)? != *expected { return Err("device_changed".into()); }
    let inventory = super::hw::refresh_local_inventory();
    let key = crate::components::capabilities::targets::target_device(
        &inventory, expected.target.as_deref().ok_or("unavailable")?).map_err(|_| "unavailable")?;
    let Ok(super::hw::LocalDevice::Cuda(card)) = inventory.resolve(&key) else { return Err("unavailable".into()) };
    if card.ordinal != 0 { return Err("restart_required".into()); }
    drama_budget(card.total_bytes.ok_or("unavailable")?, card.free_bytes.ok_or("unavailable")?,
        limit, super::hw::total_ram())
}

/// The expert cache gets what the limit leaves after Drama's own weights: a hand limit at or under them, or a card other
/// programs filled while Drama loaded, leaves it nothing, and the engine's numbers alone do not say which setting to move.
pub(super) fn drama_load_error(error: &str, limit_mb: u32) -> String {
    if !error.contains("not enough VRAM for the expert cache") {
        t!("render-drama-load-failed", error = error.to_string())
    } else if limit_mb > 0 {
        t!("render-drama-vram-limit-low", gb = (limit_mb / 1024).to_string(), error = error.to_string())
    } else {
        t!("render-drama-vram-busy", error = error.to_string())
    }
}


/// Supertonic 3 на сервере audio.cpp, на сборке устройства озвучки (`tts_backend`); другое устройство — перезагрузка.
pub(super) fn load_supertonic(repo_root: &Path, models_root: &Path) -> Result<Tts, String> {
    let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
    let key = HostKey::Supertonic {
        repo: repo_root.into(), root: models_root.into(), build,
        placement: acpp::VoicePlacement::capture(models_root, build, acpp::SUPERTONIC, super::supertonic::DIR)?,
    };
    let engine = load_or_reuse(&HOST, key.clone(), build.backend(), &PENDING_UNLOADS, || key.check_supertonic(), || {
        if !crate::engines::supertonic::installed(models_root) {
            return Err(t!("render-supertonic-missing"));
        }
        let e = crate::engines::supertonic::Model::load(repo_root, models_root).map_err(|e| t!("render-supertonic-load-failed", error = e))?;
        tracing::info!("voicing: Supertonic 3 on audiocpp_server {:?}", e.backend());
        Ok(Voice::Supertonic(e))
    })?;
    touch();
    Ok(Tts(engine, None))
}


pub(crate) fn mat3(root: &Path) -> Result<Tts, String> {
    load_mat3(&mat3::Identity::capture(root)?)
}

fn load_mat3(identity: &mat3::Identity) -> Result<Tts, String> {
    let key = HostKey::Mat3(identity.clone());
    let engine = load_or_reuse(&HOST, key, identity.placement.build.backend(), &PENDING_UNLOADS,
        || identity.verify(), || mat3::Model::load(identity).map(Voice::Mat3))?;
    touch();
    Ok(Tts(engine, None))
}

/// Audio8 TTS на сервере audio.cpp, на сборке устройства озвучки (`tts_backend`); другая модель озвучки выгружается.
pub fn audio8(repo_root: &Path, models_root: &Path) -> Result<Tts, String> {
    audio8_selected(repo_root, models_root, None)
}

pub(crate) fn warm_profile(paths: &crate::speech::SpeechPaths, engine: &str, profile: &super::profiles::ProfileSelection)
    -> Result<(), String>
{
    let selected = HostSnapshot::capture(&paths.models_root, engine, None)?.ok_or("unsupported_mode")?;
    selected.select_profile(profile)?;
    selected.bind(&paths.repo_root, engine, None).map(|_| ())
}

#[cfg(test)]
pub(super) fn profile_loads(root: &Path, sessions: &[super::profiles::synthesis::Session]) -> Result<usize, String> {
    let host = Mutex::new(None);
    let pending = PendingUnloads::default();
    let mut loads = 0;
    for session in sessions {
        let key = HostKey::Audio8 {
            repo: root.into(), root: root.join("models"), build: session.build,
            placement: acpp::VoicePlacement::capture(&root.join("models"), session.build, acpp::AUDIO8, "audio8")?,
            weights: revision(&session.path)?, profile: Some(session.clone()),
        };
        let resident = load_or_reuse(&host, key, session.build.backend(), &pending, crate::jobs::check_cancelled, || {
            loads += 1;
            Ok(session.entry())
        })?;
        assert!(resident.engine == session.entry());
    }
    Ok(loads)
}

fn audio8_selected(repo_root: &Path, models_root: &Path, profile: Option<super::profiles::synthesis::Session>) -> Result<Tts, String> {
    let path = match &profile {
        Some(session) => session.path.clone(),
        None => super::audio8::resolved(repo_root, models_root)?,
    };
    if !path.is_file() {
        return Err(t!("render-audio8-missing"));
    }
    let build = acpp::build_for(models::server_choice(models_root, "tts_backend"))?;
    let key = HostKey::Audio8 {
        repo: repo_root.into(), root: models_root.into(), build, profile: profile.clone(),
        placement: acpp::VoicePlacement::capture(models_root, build, acpp::AUDIO8, "audio8")?,
        weights: revision(&path)?,
    };
    let engine = load_or_reuse(&HOST, key.clone(), build.backend(), &PENDING_UNLOADS, || key.check_audio8(), || {
        let e = super::audio8::Model::load_selected(repo_root, models_root, profile.as_ref())
            .map_err(|e| t!("render-audio8-load-failed", error = e))?;
        key.check_audio8()?;
        if e.backend() != build.backend() {
            return Err(t!("render-model-changed"));
        }
        tracing::info!("voicing: Audio8 TTS on audiocpp_server {:?}", e.backend());
        Ok(Voice::Audio8(e))
    })?;
    touch();
    Ok(Tts(engine, None))
}

#[cfg(speech_profile = "index_tail")]
fn index_selected(repo: &Path, root: &Path, profile: super::profiles::synthesis::Session) -> Result<Tts, String> {
    profile.verify()?;
    let build = profile.build;
    let key = HostKey::IndexTail {
        root: root.into(), placement: acpp::VoicePlacement::capture(root, build, super::profiles::INDEX_MODEL, super::profiles::INDEX_PACKAGE)?,
        weights: revision(&profile.path)?, profile: profile.clone(),
    };
    let engine = load_or_reuse(&HOST, key.clone(), build.backend(), &PENDING_UNLOADS, || key.check_index(), || {
        let model = super::profiles::IndexModel::load(repo, root, profile)?;
        key.check_index()?;
        if model.backend() != build.backend() { return Err("backend_conflict".into()); }
        Ok(Voice::IndexTail(model))
    })?;
    touch();
    Ok(Tts(engine, None))
}

impl HostKey {
    fn server(&self) -> Option<&acpp::VoicePlacement> {
        match self {
            Self::Model(Model { destination: Destination::Server(server), .. }) |
            Self::Supertonic { placement: server, .. } | Self::Audio8 { placement: server, .. } => Some(server),
            Self::Mat3(identity) => Some(&identity.placement),
            #[cfg(speech_profile = "index_tail")]
            Self::IndexTail { placement, .. } => Some(placement),
            _ => None,
        }
    }

    fn stage_before_swap(&self, old: &Self) -> bool {
        match (self.server(), old.server()) {
            (Some(next), Some(prior)) => next.target != prior.target || next.build.backend() != prior.build.backend(),
            _ => !matches!(self, Self::Other(_)),
        }
    }

    fn check_supertonic(&self) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        let Self::Supertonic { root, build, placement, .. } = self else { return Err("route_changed".into()) };
        if !super::supertonic::installed(root) { return Err(t!("render-supertonic-missing")); }
        if acpp::build_for(models::server_choice(root, "tts_backend"))? != *build ||
            acpp::VoicePlacement::capture(root, *build, acpp::SUPERTONIC, super::supertonic::DIR)? != *placement {
            return Err("selection_changed".into());
        }
        Ok(())
    }

    #[cfg(speech_profile = "index_tail")]
    fn check_index(&self) -> Result<(), String> {
        let Self::IndexTail { root, profile, weights, placement } = self else { return Err("route_changed".into()) };
        crate::jobs::check_cancelled()?;
        profile.verify()?;
        if acpp::build_for(models::server_choice(root, "tts_backend"))? != profile.build
            || acpp::VoicePlacement::capture(root, profile.build, super::profiles::INDEX_MODEL,
                super::profiles::INDEX_PACKAGE)? != *placement || revision(&profile.path)? != *weights
        { return Err("generation_changed".into()); }
        Ok(())
    }

    fn check_audio8(&self) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        let Self::Audio8 { repo, root, build, weights, profile, placement } = self else { return Err(t!("render-model-changed")) };
        if profile.as_ref().is_some_and(|session| session.build != *build) { return Err("backend_conflict".into()); }
        if let Some(session) = profile { session.verify()?; }
        if acpp::build_for(models::server_choice(root, "tts_backend"))? != *build
            || acpp::VoicePlacement::capture(root, *build, acpp::AUDIO8, "audio8")? != *placement
            || revision(&super::audio8::resolved(repo, root)?)? != *weights
        {
            return Err(t!("render-model-changed"));
        }
        Ok(())
    }
}

fn voxcpm_cache_key(build: Build, path: &Path, content_key: &str) -> String {
    format!(
        "{}:{}:{}:{content_key}",
        crate::engines::acpp::VOXCPM2,
        crate::engines::models::build_name(build),
        path.display()
    )
}

/// VoxCPM2 на сервере audio.cpp в сборке устройства озвучки (`tts_backend`); тёплый клиент переиспользуется для
/// того же содержимого GGUF и перезагружается при смене key или сборки.
pub fn voxcpm(repo_root: &Path, models_root: &Path, expected_key: &str) -> Result<Tts, String> {
    let source = crate::engines::voxcpm::current_source(models_root)?;
    crate::engines::voxcpm::ensure_key(&source, expected_key)?;
    let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(models_root, "tts_backend"))
        .map_err(crate::engines::voxcpm::load_failed)?;
    let key = voxcpm_cache_key(build, &source.gguf, &source.key);
    voice(key, build.backend(), || {
        let e = crate::engines::voxcpm::Model::load_for(repo_root, models_root, source, build)?;
        tracing::info!("voicing: VoxCPM2 on audiocpp_server {:?}", e.backend());
        Ok(Voice::Voxcpm(e))
    })
}


/// Загруженный Qwen3-TTS выбранного кванта: CustomVoice для голосов модели, Base для клона (`clone`), Base с
/// адаптером русских ударений (`stress`); другой квант, другой чекпоинт или другой движок выгружаются. На сборке
/// устройства озвучки; другое устройство — после перезапуска, с причиной.
pub(super) fn load_qwen(models_root: &Path, clone: bool, stress: bool) -> Result<Tts, String> {
    Model::read(models_root, Talker::Qwen { clone: clone || stress, stress })?.qwen()
}

impl Model {
    fn qwen(&self) -> Result<Tts, String> {
        let engine = self.bind(&HOST, &PENDING_UNLOADS, || {
            let build = self.build;
            let e = match self.talker {
                Talker::Qwen { clone, stress } => qwen_tts::Engine::load(&self.root, build, &self.quant, clone, stress),
                Talker::Design => qwen_tts::Engine::load_design(&self.root, build, &self.quant),
                Talker::Higgs => return Err(t!("render-model-changed")),
            }.map_err(|e| t!("render-qwen-load-failed", error = e))?;
            if let Destination::Native(expected) = &self.destination {
                if e.native_device() != Some(expected) { return Err("device_changed".into()); }
            }
            tracing::info!("voicing: Qwen3-TTS {:?} {} on {:?} ({})", self.talker, self.quant, build, e.version());
            Ok(Voice::Qwen(e))
        })?;
        touch();
        Ok(Tts(engine, None))
    }
}

impl VersionedSnapshot {
    pub(crate) fn bind(&self, repo_root: &Path, id: &str, preset: Option<&str>) -> Result<Tts, String> {
        if self.model.talker == Talker::Higgs {
            if id != acpp::HIGGS || preset != self.preset.as_deref() {
                return Err(t!("render-model-changed"));
            }
        } else {
            self.verify(id, preset.map(str::to_owned), &self.tag())?;
        }
        let mut engine = match self.model.talker {
            Talker::Higgs => self.model.higgs(repo_root, self.watch.as_ref())?,
            _ => self.model.qwen()?,
        };
        let render = match (&engine.0.engine, &self.watch) {
            (Voice::Higgs(higgs), Some(watch)) => higgs.bound_render(watch.clone()),
            _ => acpp::HiggsRender::default(),
        };
        engine.1 = Some((self.clone(), Arc::new(render)));
        Ok(engine)
    }
}

impl Tts {
    fn expected(&self, preset: Option<&str>) -> Result<&Model, String> {
        let HostKey::Model(actual) = &self.0.key else { return Err(t!("render-model-changed")) };
        if let Some((snapshot, _)) = &self.1 {
            if preset != snapshot.preset.as_deref() {
                return Err(t!("render-model-changed"));
            }
            return Ok(&snapshot.model);
        }
        Ok(actual)
    }

    fn admit(&self, preset: Option<&str>) -> Result<&Model, String> {
        let model = self.expected(preset)?;
        let watch = self.1.as_ref().and_then(|(snapshot, _)| snapshot.watch.as_deref());
        model.admit_watched(&self.0, watch)?;
        Ok(model)
    }

    pub(crate) fn checked_tag(&self, preset: Option<&str>) -> Result<String, String> {
        match &self.0.engine {
            Voice::Supertonic(_) => Ok(fixed_tag(crate::engines::supertonic::ENGINE)),
            Voice::Mat3(model) => model.checked_tag(),
            #[cfg(speech_profile = "index_tail")]
            Voice::IndexTail(_) => { self.0.key.check_index()?; Ok(fixed_tag(super::profiles::INDEX_MODEL)) }
            Voice::Audio8(_) => {
                self.0.key.check_audio8()?;
                Ok(fixed_tag(crate::engines::audio8::ENGINE))
            }
            Voice::Drama(_) => Ok(fixed_tag(models::DRAMA_TTS)),
            _ => Ok(self.admit(preset)?.tag()),
        }
    }
}

/// Qwen3-TTS VoiceDesign: голос по описанию, одна модель на процесс вместо прочих.
pub fn qwen_design(models_root: &Path) -> Result<Tts, String> {
    Model::read(models_root, Talker::Design)?.qwen()
}

/// Выгрузить модель озвучки и освободить видеопамять.
pub fn unload() {
    if let Some(slot) = host().take() {
        Tts(slot.current.clone(), None).cancel();
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Params {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) inherit_sampling: bool,
    #[serde(skip_serializing_if = "crate::voices::voxcpm_apply::Choice::inherits")]
    pub(crate) voxcpm_adapter: crate::voices::voxcpm_apply::Choice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model_profile: Option<super::profiles::ProfileSelection>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) mat3: mat3::Options,
    pub temperature: f64,
    pub top_k: u32,
    pub top_p: f64,
    /// `fixed` — всегда `seed`; `inc` / `dec` — `seed` плюс / минус номер дубля; `random` — новый на каждый синтез.
    pub seed_mode: String,
    pub seed: u64,
    /// Потолок токенов ответа; 0 — по длине текста.
    pub max_tokens: u32,
    /// Шаги потока и скорость речи Supertonic.
    pub steps: u32,
    pub speed: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            voxcpm_adapter: Default::default(),
            inherit_sampling: false,
            model_profile: None,
            mat3: Default::default(),
            temperature: 1.0,
            top_k: 50,
            top_p: 0.95,
            seed_mode: "random".into(),
            seed: 42,
            max_tokens: 0,
            steps: crate::engines::supertonic::DEFAULT_STEPS,
            speed: crate::engines::supertonic::DEFAULT_SPEED,
        }
    }
}

impl Params {
    pub fn checked(&self) -> Result<(), String> {
        self.checked_for(None)
    }

    pub(crate) fn checked_for(&self, engine: Option<&str>) -> Result<(), String> {
        self.voxcpm_adapter.check()?;
        if !self.mat3.is_empty() {
            if engine.is_some_and(|id| id != mat3::MAT) { return Err("unsupported_mode".into()); }
            mat3::validate(&self.mat3)?;
        }
        if let Some(profile) = &self.model_profile {
            profile.checked(engine)?;
        }
        if !(0.05..=2.0).contains(&self.temperature) {
            return Err(format!("temperature {} is outside 0.05..2.0", self.temperature));
        }
        if !(1..=500).contains(&self.top_k) {
            return Err(format!("top_k {} is outside 1..500", self.top_k));
        }
        if !(0.05..=1.0).contains(&self.top_p) {
            return Err(format!("top_p {} is outside 0.05..1.0", self.top_p));
        }
        if self.seed >= SEED_RANGE {
            return Err(format!("seed {} is outside 0..{SEED_RANGE}", self.seed));
        }
        if !matches!(self.seed_mode.as_str(), "fixed" | "random" | "inc" | "dec") {
            return Err(format!("seed_mode must be fixed, inc, dec or random, not {}", self.seed_mode));
        }
        if self.max_tokens > crate::engines::MAX_TOKENS_LIMIT {
            return Err(format!("max_tokens {} is above {}", self.max_tokens, crate::engines::MAX_TOKENS_LIMIT));
        }
        if !(1..=32).contains(&self.steps) {
            return Err(format!("steps {} is outside 1..32", self.steps));
        }
        if !(0.5..=2.0).contains(&self.speed) {
            return Err(format!("speed {} is outside 0.5..2.0", self.speed));
        }
        Ok(())
    }

    /// The sampling defaults of an engine's manifest, as the window sets them when the engine is chosen.
    pub fn engine_defaults(&mut self, engine: &crate::engines::Engine) {
        for spec in &engine.params {
            match spec.key {
                "temperature" => self.temperature = spec.default,
                "top_k" => self.top_k = spec.default as u32,
                "top_p" => self.top_p = spec.default,
                "max_tokens" => self.max_tokens = spec.default as u32,
                "steps" => self.steps = spec.default as u32,
                "speed" => self.speed = spec.default,
                _ => {}
            }
        }
    }
}

/// Сколько секунд обычно звучит текст на этом языке (для потолка токенов и сторожа).
pub fn expected_secs(text: &str, lang: &str) -> f64 {
    let chars = text.chars().filter(|c| c.is_alphanumeric()).count() as f64;
    (chars / dub_core::fit::table_cps(pace_lang(text, lang))).max(0.6)
}

/// The language a phrase is paced by: the one it is set to, else what its letters say — ideographs Chinese, kana
/// Japanese, Hangul Korean (a sign of theirs is a syllable, two to three times a Russian letter), any other Russian.
pub fn pace_lang<'a>(text: &str, lang: &'a str) -> &'a str {
    if !lang.is_empty() && lang != "auto" {
        return lang;
    }
    let (mut han, mut kana, mut hangul, mut other) = (0usize, 0usize, 0usize, 0usize);
    for c in text.chars().filter(|c| c.is_alphanumeric()) {
        match c as u32 {
            0x3040..=0x30ff => kana += 1,
            0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff => han += 1,
            0xac00..=0xd7af => hangul += 1,
            _ => other += 1,
        }
    }
    if kana > 0 && kana + han > other {
        "ja"
    } else if han > other {
        "zh"
    } else if hangul > other {
        "ko"
    } else {
        "ru"
    }
}

/// Seconds of sound past which a phrase of `chars` letters and digits is a runaway.
fn runaway_secs(chars: usize, lang: &str) -> f64 {
    let lang = if lang.is_empty() || lang == "auto" { "ru" } else { lang };
    chars as f64 * RUNAWAY_PER_CHAR * (RUNAWAY_CPS / dub_core::fit::table_cps(lang)).max(1.0) + RUNAWAY_SLACK
}

/// Higgs stops a second past the runaway length: what it says by then is judged a runaway and voiced again, and a
/// phrase read at any pace short of that is not cut.
fn token_cap(chars: usize, lang: &str) -> u32 {
    ((((runaway_secs(chars, lang) + 1.0) * FRAMES_PER_SEC).ceil() as u32) + CODEBOOK_DELAY).clamp(64, 2048)
}

/// Секунд звука на знак, выше которых фраза считается разнесённой: вдвое медленнее обычного чтения, плюс запас на
/// короткие фразы; медленные голоса читают в пределах этого.
const RUNAWAY_PER_CHAR: f64 = 0.2;
const RUNAWAY_SLACK: f64 = 3.0;
/// Секунд звука на знак, ниже которых фраза считается оборванной (22 знака в секунду; обычное чтение — 9–13).
const CUTOFF_PER_CHAR: f64 = 0.045;
/// Знаков в секунду у языка, на котором подобран предел разноса (русский): у языков, где знак звучит дольше
/// (иероглиф — слог), предел на знак растёт во столько же раз.
const RUNAWAY_CPS: f64 = 13.0;
/// Доля отсчётов у полной шкалы, с которой звук считается клиппированным: уровень, на котором open-tts-eval бракует
/// клип (0,01; с 0,001 он только предупреждает).
const CLIP_LEVEL: f32 = 0.999;
const CLIP_SHARE: f64 = crate::audio::flags::CLIP_SHARE;
/// Щелчок в конце: наибольший скачок последних 30 мс к уровню предыдущих 200 мс (open-tts-eval, порог 4).
const CLICK_RATIO: f64 = 4.0;
/// The rate the click is measured at, as open-tts-eval does: a sample step of the same sound shrinks as the rate grows,
/// so one threshold holds only at one rate.
const CLICK_RATE: usize = 24_000;


/// The largest sample step in the last 30 ms, measured at [`CLICK_RATE`]: as a ratio to the RMS of the 200 ms before
/// it, and as it is.
fn tail_click(samples: &[f32], sr: usize) -> (f64, f64) {
    let window = sr * 230 / 1000 + 1;
    if sr == 0 || samples.len() < window {
        return (0.0, 0.0);
    }
    let end = &samples[samples.len() - window..];
    let at_rate: Vec<f32> = if sr == CLICK_RATE {
        end.to_vec()
    } else {
        match audio_post::resample::mono(end, sr as u32, CLICK_RATE as u32) {
            Ok(x) => x,
            Err(e) => {
                tracing::error!("[ERROR] the end of a take could not be resampled to measure a click: {e:#}");
                return (0.0, 0.0);
            }
        }
    };
    let tail = CLICK_RATE * 30 / 1000;
    if at_rate.len() < tail + 2 {
        return (0.0, 0.0);
    }
    let split = at_rate.len() - tail;
    let jump = at_rate[split - 1..].windows(2).map(|w| (w[1] - w[0]).abs() as f64).fold(0.0, f64::max);
    let before = &at_rate[..split];
    let rms = (before.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / before.len() as f64).sqrt();
    let ratio = if rms < 1e-4 { if jump > 0.05 { f64::INFINITY } else { 0.0 } } else { jump / rms };
    (ratio, jump)
}

/// How much the asked `speed` stretches speech against the engine's usual pace (see `defect`).
pub fn pace_of(speed: f64) -> f64 {
    if speed.is_finite() && speed > 0.0 { crate::engines::supertonic::DEFAULT_SPEED / speed } else { 1.0 }
}

/// Дефект синтеза по сэмплам: разнос, обрыв, тишина, гул (пороги Dub, подобраны на 149 клипах QC-прогона),
/// клиппинг и щелчок в конце (open-tts-eval). `pace` — во сколько раз заказанный темп растягивает речь (1 — обычный
/// темп, 2 — вдвое медленнее, 0,5 — вдвое быстрее): пределы обрыва и разноса идут за ним. `pause_secs` — тишина,
/// которую текст задаёт внутри дубля (`[pause 5s]`): она не разнос и не обрыв модели, судят только слова.
pub fn defect(samples: &[f32], sr: i32, chars: usize, lang: &str, pace: f64, pause_secs: f64) -> Option<&'static str> {
    if sr <= 0 || samples.is_empty() {
        return Some("silence");
    }
    let srn = sr as usize;
    let dur = samples.len() as f64 / srn as f64;
    let speech_dur = (dur - pause_secs.max(0.0)).max(0.0);
    let pace = if pace.is_finite() && pace > 0.0 { pace } else { 1.0 };
    if chars >= 1 && speech_dur > runaway_secs(chars, lang) * pace.max(1.0) {
        return Some("runaway");
    }
    if chars >= 4 && speech_dur < chars as f64 * CUTOFF_PER_CHAR * pace.min(1.0) {
        return Some("cutoff");
    }
    let clipped = samples.iter().filter(|v| v.abs() >= CLIP_LEVEL).count() as f64 / samples.len() as f64;
    if clipped >= CLIP_SHARE {
        return Some("clipping");
    }
    let w = srn / 40;
    if w == 0 || samples.len() < w * 4 {
        return None;
    }
    let rms: Vec<f64> = samples.chunks_exact(w).map(|c| (c.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / w as f64).sqrt()).collect();
    let peak = rms.iter().cloned().fold(0.0f64, f64::max);
    if peak < 0.02 {
        return Some("silence");
    }
    let silent = rms.iter().filter(|&&r| r < peak * 0.0316).count() as f64 / rms.len() as f64;
    let trough = rms.iter().cloned().filter(|&r| r > 1e-9).fold(peak, f64::min);
    let range = 20.0 * (peak / trough.max(1e-9)).log10();
    if range < 16.0 && silent < 0.03 {
        return Some("hum");
    }
    None
}

/// A click at the take's end (open-tts-eval's measure: the largest step of the last 30 ms over the RMS of the 200 ms
/// before it, at 24 kHz, above 4) is taken out by fading those 30 ms to nothing, the way TTS tools clean a take's end,
/// instead of throwing the take away: the voice has died down there by the measure's own premise. True when it was.
pub fn soften_tail_click(samples: &mut [f32], sr: usize) -> bool {
    if tail_click(samples, sr).0 <= CLICK_RATIO {
        return false;
    }
    let n = (sr * 30 / 1000).min(samples.len());
    let start = samples.len() - n;
    for (k, v) in samples[start..].iter_mut().enumerate() {
        *v *= 1.0 - (k + 1) as f32 / n as f32;
    }
    true
}

pub fn defect_name(kind: &str) -> String {
    match kind {
        "runaway" => t!("render-defect-runaway"),
        "cutoff" => t!("render-defect-cutoff"),
        "silence" => t!("render-defect-silence"),
        "hum" => t!("render-defect-hum"),
        "clipping" => t!("render-defect-clipping"),
        "click" => t!("render-defect-click"),
        other => other.to_string(),
    }
}

pub struct Synth {
    pub samples: Vec<f32>,
    pub sr: i32,
    pub seed: u64,
    pub temperature: f64,
    pub defects: Vec<&'static str>,
    pub seconds: f64,
    /// The take's own defect when every attempt had one and this is the least damaged of them.
    pub flawed: Option<&'static str>,
    /// BLAKE3 hex of the source bytes decoded for a Qwen clone take.
    pub reference_digest: Option<String>,
}

pub struct Request<'a> {
    /// How much the asked speed stretches speech (`pace_of`), 1 for an engine that reads no speed: the guard's limits
    /// of a cut-off and a runaway take follow it.
    pub pace: f64,
    pub text: &'a str,
    pub lang: &'a str,
    pub ref_wav: Option<&'a Path>,
    pub ref_text: Option<&'a str>,
    /// Голос движка без клона (Supertonic, Qwen3-TTS).
    pub preset: Option<&'a str>,
    /// Как говорить — указание движку, который его читает (Qwen3-TTS, Drama 3).
    pub instruct: Option<&'a str>,
    pub params: &'a Params,
    /// Рекомендуемые дефолты движка — на них идёт повтор после дефектного дубля (см. `synth`).
    pub recommended: &'a Params,
    /// Сид случайного режима: вызывающий даёт разный на каждый дубль.
    pub fresh_seed: u64,
    /// Куда отдавать звук по мере синтеза, если движок умеет потоком.
    pub live: Option<Arc<crate::speech::stream::Phrase>>,
}

/// One attempt at a phrase, owned by the guarded synthesis thread.
struct Call {
    fixture: Option<(FixtureBuild, String)>,
    mat3: mat3::Options,
    profile: Option<super::profiles::ProfileSelection>,
    text: String,
    lang: String,
    ref_wav: Option<PathBuf>,
    ref_text: Option<String>,
    preset: Option<String>,
    instruct: Option<String>,
    opts: String,
    drama: drama::Params,
    max_tokens: u32,
    steps: u32,
    speed: f64,
    seed: u64,
}

/// Whether a block's pieces are played aloud as they come (an agent speaking) rather than only rendered into the
/// project: a project render passes its phrase too, so `live` being there says nothing of how the block is heard.
fn played_aloud(live: &Option<Arc<crate::speech::stream::Phrase>>) -> bool {
    live.as_ref().is_some_and(|phrase| phrase.is_aloud())
}

struct LiveSink(Mutex<Option<Arc<crate::speech::stream::Phrase>>>);

#[cfg(test)]
pub(crate) fn test_conversion_stop(phrase: Arc<crate::speech::stream::Phrase>,
    requested: impl Fn() -> bool, stop_tts: impl Fn()) -> Result<(), String> {
    Guard {
        name: "test", operation: Operation::Synth, gate: None, timeout: Duration::from_secs(5),
        grace: Duration::from_secs(2), poll: Duration::from_millis(1),
    }.run(Some(phrase), requested, stop_tts, || panic!("stalled"), |sink| {
        let sink = sink.unwrap();
        sink.chunk(&[0.5; 2560], 16_000);
        sink.chunk(&[0.7; 2560], 16_000);
        Ok(())
    })
}

impl LiveSink {
    fn with_phrase<T>(&self, send: impl FnOnce(&crate::speech::stream::Phrase) -> T) -> Option<T> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).as_deref().map(send)
    }

    fn chunk(&self, samples: &[f32], sr: u32) {
        let phrase = {
            let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let Some(phrase) = guard.as_ref() else { return };
            if phrase.conversion.is_none() { return phrase.chunk(samples, sr); }
            phrase.clone()
        };
        if let Some(conversion) = &phrase.conversion {
            if let Err(reason) = conversion.push(samples, sr, |pcm, rate| {
                self.with_phrase(|live| live.chunk(pcm, rate));
            }) {
                conversion.fail(reason);
            }
        }
    }

    fn retry_callback(&self) -> impl Fn() + '_ {
        let mark = self.with_phrase(|phrase| phrase.mark());
        move || {
            if let Some(mark) = mark {
                self.with_phrase(|phrase| match &phrase.conversion {
                    Some(conversion) => conversion.fail("unavailable"),
                    None => phrase.rewind(mark),
                });
            }
        }
    }

    fn close(&self) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take();
    }
}

fn native_text(text: String, instruct: Option<&str>, drama: bool) -> String {
    let Some(direction) = instruct.filter(|_| drama) else { return text };
    let style = direction
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
        .filter(|part| part.chars().any(char::is_alphanumeric))
        .collect::<Vec<_>>()
        .join(" ");
    if style.is_empty() { text } else { format!("[{style}] {text}") }
}

fn drama_phrase(
    text: &str, sr: u32, joined: bool, stream: Option<&LiveSink>,
    speak: impl FnOnce(&str) -> Result<Vec<f32>, drama::DramaError>,
    speak_stream: impl FnOnce(&str, &LiveSink) -> Result<Vec<f32>, drama::DramaError>,
) -> Result<(Vec<f32>, i32), String> {
    let mut samples = match stream {
        Some(sink) => speak_stream(text, sink),
        None => speak(text),
    }.map_err(|err| match err {
        drama::DramaError::Cancelled => crate::jobs::CANCELLED.to_string(),
        other => other.to_string(),
    })?;
    if joined {
        samples = crate::audio::trim::trim_edges(&samples, sr).0;
    } else {
        crate::audio::trim::limit_padding(&mut samples, sr);
    }
    Ok((samples, sr as i32))
}

#[derive(Clone)]
enum Warm {
    Local,
    Server(Weak<()>),
}

struct Attempt {
    single_shot: bool,
    now: Arc<dyn Fn() -> Instant + Send + Sync>,
    owner: Option<Weak<Resident<Voice>>>,
    started: OnceLock<Instant>,
    base: Duration,
    previous: Option<Warm>,
    server: Mutex<Option<Weak<()>>>,
    observed: OnceLock<Option<&'static str>>,
    cold: std::sync::atomic::AtomicBool,
    stopped: std::sync::atomic::AtomicBool,
}

thread_local! {
    // Only the guard's dedicated phrase thread may spend this budget.
    static ATTEMPT: OnceLock<Arc<Attempt>> = const { OnceLock::new() };
}

impl Attempt {
    fn new(base: Duration, previous: Option<Warm>) -> Self {
        Self {
            single_shot: crate::jobs::current().is_some_and(|job| job.probe),
            now: Arc::new(Instant::now), owner: None, started: OnceLock::new(), base,
            cold: std::sync::atomic::AtomicBool::new(previous.is_none()),
            previous, server: Mutex::new(None), observed: OnceLock::new(), stopped: Default::default(),
        }
    }

    fn begin(&self) {
        self.started.get_or_init(|| {
            // The previous weights may have been unloaded while waiting for the backend gate.
            if matches!(&self.previous, Some(Warm::Server(old)) if old.strong_count() == 0) {
                self.cold.store(true, std::sync::atomic::Ordering::Release);
            }
            (self.now)()
        });
    }

    fn elapsed(&self) -> Duration {
        self.started.get().map_or(Duration::ZERO, |start| (self.now)().saturating_duration_since(*start))
    }

    fn timeout(&self) -> Duration {
        if self.cold.load(std::sync::atomic::Ordering::Acquire) {
            self.base + Duration::from_secs(WEIGHTS_LOAD_SECS)
        } else {
            self.base
        }
    }

    fn remaining(&self) -> Duration {
        let elapsed = self.elapsed();
        self.timeout().saturating_sub(elapsed)
    }
}

pub(super) fn admitted() -> Result<(), String> {
    validate_admission(None)
}

fn validate_admission(backend: Option<Backend>) -> Result<(), String> {
    ATTEMPT.with(|slot| {
        let Some(attempt) = slot.get() else { return Ok(()) };
        attempt.begin();
        let Some(owner) = &attempt.owner else { return Ok(()) };
        let resident = owner.upgrade().ok_or_else(|| t!("render-model-changed"))?;
        if resident.retired.get().is_some() || backend.is_some_and(|actual| actual != resident.backend) {
            return Err(t!("render-model-changed"));
        }
        match &resident.key {
            HostKey::Audio8 { .. } => resident.key.check_audio8(),
            #[cfg(speech_profile = "index_tail")]
            HostKey::IndexTail { .. } => resident.key.check_index(),
            HostKey::Mat3(identity) => identity.verify(),
            HostKey::Supertonic { .. } => resident.key.check_supertonic(),
            HostKey::Model(model) if model.talker == Talker::Higgs => model.check_selection(),
            HostKey::Model(model) => model.admit(&resident),
            _ => Ok(()),
        }
    })?;
    remaining(Duration::MAX).map(drop)
}

pub(super) fn remaining(default: Duration) -> Result<Duration, String> {
    ATTEMPT.with(|slot| {
        let Some(attempt) = slot.get() else { return Ok(default) };
        crate::jobs::check_cancelled()?;
        let left = attempt.remaining();
        if left.is_zero() || attempt.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Err(crate::jobs::CANCELLED.into());
        }
        Ok(left)
    })
}

pub(super) fn controlled() -> bool {
    ATTEMPT.with(|slot| slot.get().is_some())
}

pub(super) fn single_shot() -> bool {
    ATTEMPT.with(|slot| slot.get().is_some_and(|attempt| attempt.single_shot))
}

pub(super) fn observe_session(server: &Arc<acpp_server::Server>, model: &str) -> Result<(), String> {
    validate_admission(Some(server.config().backend))?;
    ATTEMPT.with(|slot| {
        if let Some(attempt) = slot.get() {
            let _ = attempt.observed.set(crate::app::hub::device::observed(server, model));
        }
    });
    Ok(())
}

pub(super) fn server_session(weights: Option<&Arc<()>>) -> Result<(), String> {
    remaining(Duration::MAX)?;
    ATTEMPT.with(|slot| {
        let Some(attempt) = slot.get() else { return };
        let current = weights.map(Arc::downgrade);
        let reused = matches!((&attempt.previous, &current),
            (Some(Warm::Server(old)), Some(new)) if old.ptr_eq(new));
        *attempt.server.lock().unwrap_or_else(|p| p.into_inner()) = current;
        if !reused {
            attempt.cold.store(true, std::sync::atomic::Ordering::Release);
        }
    });
    Ok(())
}

struct Guard<'a> {
    name: &'static str,
    operation: Operation,
    gate: Option<&'a OperationGate>,
    timeout: Duration,
    grace: Duration,
    poll: Duration,
}

impl Guard<'_> {
    #[cfg(test)]
    fn run<T: Send + 'static>(
        &self, live: Option<Arc<crate::speech::stream::Phrase>>, cancelled: impl Fn() -> bool,
        cancel: impl Fn(), retire: impl FnOnce(),
        work: impl FnOnce(Option<Arc<LiveSink>>) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let attempt = Arc::new(Attempt::new(self.timeout, Some(Warm::Local)));
        attempt.begin();
        self.run_attempt(attempt, live, cancelled, cancel, retire, work)
    }

    fn run_attempt<T: Send + 'static>(
        &self, attempt: Arc<Attempt>, live: Option<Arc<crate::speech::stream::Phrase>>, cancelled: impl Fn() -> bool,
        cancel: impl Fn(), retire: impl FnOnce(),
        work: impl FnOnce(Option<Arc<LiveSink>>) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        debug_assert_eq!(self.timeout, attempt.base);
        if cancelled() {
            return Err(crate::jobs::CANCELLED.into());
        }
        let operation = self.operation;
        let lease = self.gate.map(|gate| gate.reserve(self.name, operation)).transpose()?;
        let worker_lease = lease.clone();
        let live = live.map(|phrase| Arc::new(LiveSink(Mutex::new(Some(phrase)))));
        let sink = live.clone();
        let worker_attempt = attempt.clone();
        let job = crate::jobs::current();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _entered = job.map(crate::jobs::enter);
            ATTEMPT.with(|slot| assert!(slot.set(worker_attempt).is_ok()));
            let sender = tx;
            let reservation = worker_lease;
            let result = work(sink.clone());
            if let Some(sink) = sink {
                sink.close();
            }
            drop(reservation);
            let _ = sender.send(result);
        });

        let mut stopping = None;
        let result = loop {
            let stop_requested = cancelled();
            if stopping.is_none() && (stop_requested || attempt.remaining().is_zero()) {
                attempt.stopped.store(true, std::sync::atomic::Ordering::Release);
                if let Some(sink) = &live {
                    sink.with_phrase(|phrase| {
                        if let Some(conversion) = &phrase.conversion { conversion.cancel(); }
                    });
                    sink.close();
                }
                let reason = if stop_requested { "cancel" } else { "timeout" };
                tracing::warn!("voicing guard: asking {} ({operation}) to stop after {:.1}s ({reason})", self.name, attempt.elapsed().as_secs_f64());
                stopping = Some((Instant::now() + self.grace, reason));
            }
            let left = if let Some((deadline, _)) = stopping {
                // A native call can clear its stop flag as it starts.
                cancel();
                deadline.saturating_duration_since(Instant::now())
            } else {
                attempt.remaining()
            };
            match rx.recv_timeout(left.min(self.poll)) {
                Err(mpsc::RecvTimeoutError::Timeout) if stopping.is_some() && left.is_zero() => {
                    let error = t!("render-engine-stuck", engine = self.name, seconds = attempt.elapsed().as_secs());
                    let (_, reason) = stopping.unwrap();
                    tracing::error!("voicing guard: {error} ({operation}) [{reason}]");
                    retire();
                    return Err(format!("{ENGINE_STUCK}: {error} ({operation}) [{reason}]"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ if stop_requested || cancelled() => break Err(crate::jobs::CANCELLED.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(format!("{} ({operation})", t!("render-synth-thread-ended"))),
                Ok(_) if stopping.is_some() || attempt.remaining().is_zero() => {
                    let error = t!("render-synth-timeout", engine = self.name, seconds = attempt.timeout().as_secs());
                    break Err(format!("{error} ({operation})"));
                }
                Ok(result) => break result,
            }
        };
        if result.is_err() && attempt.owner.as_ref().and_then(Weak::upgrade)
            .is_some_and(|owner| matches!(owner.key, HostKey::Drama(..)))
        {
            retire();
        }
        result
    }
}

fn run_guarded(engine: &Tts, call: Call, attempt: Arc<Attempt>, live: Option<Arc<crate::speech::stream::Phrase>>, operation: Operation, retry: bool) -> Result<(Vec<f32>, i32, Option<String>), String> {
    if engine.0.retired.get().is_some() {
        return Err(t!("render-model-changed"));
    }
    let drama = matches!(engine.0.engine, Voice::Drama(_));
    let gate = match &engine.0.engine {
        Voice::Drama(_) => Some(&DRAMA_GATE),
        #[cfg(speech_profile = "index_tail")]
        Voice::IndexTail(_) => Some(&engine.0.gate),
        Voice::Higgs(_) | Voice::Qwen(_) | Voice::Mat3(_) | Voice::Audio8(_) | Voice::Voxcpm(_) => Some(&engine.0.gate),
        _ => None,
    };
    let guard = Guard {
        name: engine.name(), operation, gate,
        timeout: attempt.base, grace: Duration::from_secs(GUARD_GRACE_SECS), poll: GUARD_POLL,
    };
    let converting = live.as_ref().is_some_and(|phrase| phrase.conversion.is_some());
    let aloud = played_aloud(&live) || converting;
    let output = live.clone();
    let eng = engine.clone();
    let retire = || retire_if_current(&HOST, &engine.0);
    if !matches!(engine.0.engine, Voice::Mat3(_) | Voice::Audio8(_) | Voice::Higgs(_) | Voice::Voxcpm(_))
        && !matches!(&engine.0.key, HostKey::Model(Model { talker: Talker::Qwen { clone: true, .. }, .. }))
    {
        attempt.begin();
    }
    let cancelled = || crate::jobs::cancelled() || output.as_ref()
        .and_then(|phrase| phrase.conversion.as_ref()).is_some_and(|vc| vc.stopped());
    guard.run_attempt(attempt, live, cancelled, || engine.cancel(), retire, move |live| {
        remaining(Duration::MAX)?;
        let Call { mat3, fixture, profile, text: t, lang, ref_wav: rw, ref_text: rt, preset, instruct, opts: op, drama: dp, max_tokens, steps, speed, seed } = call;
        let t = native_text(t, instruct.as_deref(), drama);
        // an engine that does not stream gives the window the whole take once it is done
        let mut streamed = false;
        let r = match (&eng.0.engine, rw) {
            (Voice::Higgs(e), rw) => {
                streamed = live.is_some();
                let sr = e.sample_rate();
                let rewind = live.as_deref().map(LiveSink::retry_callback);
                serde_json::from_str::<serde_json::Map<String, Value>>(&op).map_err(|e| e.to_string()).and_then(|opts| {
                    let model = eng.expected(preset.as_deref())?;
                    model.check_resident(&eng.0)?;
                    let language = matches!(operation, Operation::Transfer(_)).then_some(lang.as_str());
                    let result = e.speak(&t, rw.as_deref(), rt.as_deref(), opts, &mut |piece| {
                        if let Some(phrase) = &live {
                            phrase.chunk(piece, sr);
                        }
                    }, aloud, &|| {
                        if let Some(rewind) = &rewind {
                            rewind();
                        }
                    }, eng.1.as_ref().filter(|_| !retry).map(|(_, render)| render.as_ref()), language).and_then(|samples| {
                        // Higgs refreshes the server inside speak; its id alone does not identify the GGUF.
                        model.check_higgs_server(e)?;
                        Ok((samples, sr as i32, None))
                    });
                    if model.physical_higgs.is_some() && result.as_ref().is_err_and(|error| *error == t!("render-model-changed")) {
                        retire_if_current(&HOST, &eng.0);
                    }
                    result
                })
            }
            (Voice::Mat3(model), wav) => {
                streamed = live.is_some();
                model.speak(&t, &lang, seed, wav.as_deref(), &mat3, |piece| {
                    if let Some(phrase) = &live { phrase.chunk(piece, 24_000); }
                }).map(|samples| (samples, 24_000, None))
            }
            (Voice::Audio8(e), rw) => {
                eng.0.key.check_audio8()?;
                streamed = live.is_some();
                let sr = e.sample_rate();
                serde_json::from_str::<serde_json::Map<String, Value>>(&op).map_err(|e| e.to_string()).and_then(|opts| {
                    e.speak_selected(&t, &lang, rw.as_deref(), rt.as_deref(), opts, profile.as_ref(), &mut |piece| {
                        if let Some(phrase) = &live {
                            phrase.chunk(piece, sr);
                        }
                    })
                    .map(|samples| (samples, sr as i32, None))
                })
            }
            #[cfg(speech_profile = "index_tail")]
            (Voice::IndexTail(model), Some(reference)) => {
                eng.0.key.check_index()?;
                let selection = profile.as_ref().ok_or("profile_required")?;
                model.speak(&t, &lang, &reference, selection).map(|(samples, rate)| (samples, rate as i32, None))
            }
            #[cfg(speech_profile = "index_tail")]
            (Voice::IndexTail(_), None) => Err("reference_missing".into()),
            (Voice::Voxcpm(e), rw) => {
                streamed = live.is_some();
                let sr = e.sample_rate();
                let options = crate::engines::voxcpm::speak_options(seed, max_tokens);
                e.speak(&t, &lang, rw.as_deref(), rt.as_deref(), options, &mut |piece| {
                    if let Some(phrase) = &live {
                        phrase.chunk(piece, sr);
                    }
                })
                .map(|samples| (samples, sr as i32, None))
            }
            (Voice::Drama(e), Some(rw)) => match rt.as_deref().filter(|t| !t.trim().is_empty()) {
                Some(rt) => {
                    let HostKey::Drama(key, device) = &eng.0.key else { return Err(t!("render-model-changed")) };
                    if drama_device(&key.root)? != *device { return Err("device_changed".into()); }
                    match &fixture {
                        Some((build, wire)) if build.key == *key && wire == &t => {}
                        Some(_) => return Err("drama_fixture_changed".into()),
                        None => check_drama_job(key.mode)?,
                    }
                    let limit = models::drama_vram_limit_mb(&key.root);
                    let pinned = drama_abi::Prepared::capture(&key.root, limit, key.mode)?;
                    if pinned.key != *key || e.ipa_mode() != key.mode.ru_ipa_compat || eng.0.retired.get().is_some() {
                        return Err(t!("render-model-changed"));
                    }
                    remaining(Duration::MAX)?;
                    let sr = e.sample_rate();
                    let stream = live.as_deref().filter(|_| e.supports_streaming());
                    streamed = stream.is_some();
                    let joined = matches!(operation, Operation::Block { joined: true, .. });
                    drama_phrase(&t, sr, joined, stream,
                        |text| e.speak(text, &rw, rt, &dp),
                        |text, sink| e.speak_stream(text, &rw, rt, &dp, &|a: &[f32]| sink.chunk(a, sr)),
                    ).map(|(samples, sr)| (samples, sr, None))
                }
                None => Err(t!("render-drama-no-ref-text")),
            },
            (Voice::Drama(_), None) => Err(t!("drama-needs-voice")),
            (Voice::Supertonic(e), _) => match preset.as_deref() {
                Some(voice) => e.speak(&t, &lang, voice, steps, speed, seed).map(|a| (a, e.sample_rate() as i32, None)),
                None => Err(t!("speech-voice-preset-needed")),
            },
            (Voice::Qwen(e), rw) => {
                // the VoiceDesign talker makes the voice from the description alone
                let designed = preset.is_none() && rw.is_none() && instruct.as_deref().is_some_and(|d| !d.trim().is_empty());
                match if designed { Ok(None) } else { qwen_reference(preset.as_deref(), rw.as_deref()) } {
                    Ok(reference) => {
                        let digest = reference.as_ref().map(|r| r.digest.clone());
                        let say = crate::engines::qwen_tts::Say {
                            text: &t,
                            lang: &lang,
                            speaker: preset.as_deref(),
                            reference: reference.as_ref().map(|r| (r.audio.as_slice(), rt.as_deref())),
                            instruct: instruct.as_deref().filter(|_| preset.is_some() || designed),
                            seed,
                            temperature: dp.temperature,
                            top_k: dp.top_k,
                            top_p: dp.top_p,
                            max_new_tokens: max_tokens as i32,
                        };
                        streamed = live.is_some();
                        let sink = live.clone().map(|phrase| move |a: &[f32]| phrase.chunk(a, crate::engines::qwen_tts::SAMPLE_RATE));
                        eng.admit(say.speaker)?;
                        e.speak(&say, sink.as_ref().map(|f| f as &(dyn Fn(&[f32]) + Sync)))
                            .map(|a| (a, crate::engines::qwen_tts::SAMPLE_RATE as i32, digest))
                    }
                    Err(err) => Err(err),
                }
            }
        };
        if converting {
            let (_, _, digest) = r?;
            if !streamed { return Err("missing_contract".into()); }
            let sink = live.as_ref().ok_or("unavailable")?;
            let phrase = sink.0.lock().unwrap_or_else(|p| p.into_inner()).clone().ok_or("cancelled")?;
            let vc = phrase.conversion.as_ref().ok_or("missing_contract")?;
            let converted = vc.finish(|pcm, rate| {
                sink.with_phrase(|live| live.chunk(pcm, rate));
            })?;
            return Ok((converted.samples, converted.rate as i32, digest));
        }
        if let (Some(phrase), Ok((samples, sr, _)), false) = (&live, &r, streamed) {
            phrase.chunk(samples, *sr as u32);
        }
        r
    })
}


struct QwenReference {
    audio: Arc<Vec<f32>>,
    digest: String,
}

type QwenReferenceCache = Mutex<Option<(String, Arc<Vec<f32>>)>>;

/// What Qwen3-TTS speaks with: a voice of the model needs nothing more; a clone needs its reference as mono 24 kHz,
/// kept for unchanged source bytes without holding a lock while the snapshot is decoded.
fn qwen_reference(preset: Option<&str>, reference: Option<&Path>) -> Result<Option<QwenReference>, String> {
    static KEPT: QwenReferenceCache = Mutex::new(None);
    qwen_reference_with(preset, reference, &KEPT, decode_qwen_reference)
}

fn qwen_reference_with(
    preset: Option<&str>, reference: Option<&Path>, cache: &QwenReferenceCache,
    decode: impl FnOnce(&[u8]) -> Result<Vec<f32>, String>,
) -> Result<Option<QwenReference>, String> {
    match (preset, reference) {
        (Some(_), _) => Ok(None),
        (None, Some(wav)) => {
            let source = std::fs::read(wav).map_err(|e| format!("{}: {e}", wav.display()))?;
            let digest = blake3::hash(&source).to_hex().to_string();
            {
                let kept = cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((cached, audio)) = kept.as_ref() {
                    if cached == &digest {
                        return Ok(Some(QwenReference { audio: audio.clone(), digest }));
                    }
                }
            }
            let audio = Arc::new(decode(&source)?);
            *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((digest.clone(), audio.clone()));
            Ok(Some(QwenReference { audio, digest }))
        }
        (None, None) => Err(t!("speech-voice-preset-needed")),
    }
}

fn decode_qwen_reference(source: &[u8]) -> Result<Vec<f32>, String> {
    // FFmpeg publishes the result by rename. Do not hold a Windows handle to its destination.
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let input = dir.path().join("source.wav");
    let output = dir.path().join("decoded.wav");
    std::fs::write(&input, source).map_err(|e| e.to_string())?;
    crate::audio::media::extract_audio(&input, &output, crate::engines::qwen_tts::SAMPLE_RATE, 1)?;
    let (audio, sr) = crate::audio::wavio::read_mono_f32(&output)?;
    if sr != crate::engines::qwen_tts::SAMPLE_RATE {
        return Err(format!("qwen3-tts: decoded reference has sample rate {sr}, not {}", crate::engines::qwen_tts::SAMPLE_RATE));
    }
    Ok(audio)
}

/// Кадров Drama 3 на фразу: ожидаемая длина с запасом вдвое (у Drama 21,5 кадра на секунду речи).
fn drama_frames(expected: f64, max_tokens: u32) -> u32 {
    if max_tokens > 0 {
        return max_tokens.clamp(64, DRAMA_MAX_LEN);
    }
    ((expected * drama::FRAMES_PER_SECOND * 2.0).ceil() as u32 + 32).clamp(64, DRAMA_MAX_LEN)
}

/// How bad a defective take is among the takes that still hold speech, the least bad first; None for a take with no
/// speech in it (silence, a hum), which is never given to the person. A click at the end is faded out with the take's
/// edges, clipping is heard but understood, a cut-off or drawn-out phrase may lack or add words — the check by ear
/// (recognition of the take against its text) is what names those, as TTS quality tools do it.
fn usable_rank(kind: &str) -> Option<u8> {
    match kind {
        "clipping" => Some(1),
        "runaway" | "cutoff" => Some(2),
        _ => None,
    }
}

#[derive(Default)]
struct Candidates {
    best: Option<(u8, usize, Synth)>,
}

impl Candidates {
    fn consider(&mut self, kind: &str, attempt: usize, synth: Synth) {
        let Some(rank) = usable_rank(kind) else { return };
        if self.best.as_ref().is_none_or(|(r, _, _)| rank < *r) {
            self.best = Some((rank, attempt, synth));
        }
    }
}

/// Seconds of work an engine took on this machine per second of speech expected, lately: a slow card or the processor
/// takes many times what a fast card does, and its phrase is not cut off as hung for that.
static PACE: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());

/// How long a phrase of `expected` seconds may take `engine` before it is taken for hung: eight times the speech, three
/// times what this engine took here lately when that is longer, 45 s at least, half an hour at most.
fn guard_timeout(engine: &str, expected: f64) -> Duration {
    let lately = PACE.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(e, _)| e == engine).map_or(0.0, |(_, p)| *p);
    Duration::from_secs_f64((expected.max(0.5) * (8.0f64).max(3.0 * lately)).clamp(45.0, 1800.0))
}

/// `engine` took `took` for a phrase of `expected` seconds; `finished` — it gave its answer, else it ran out of time,
/// and took at least that much: the next phrase then waits half as long again.
fn note_pace(engine: &str, expected: f64, took: Duration, finished: bool) {
    let pace = took.as_secs_f64() / expected.max(0.5) * if finished { 1.0 } else { 1.5 };
    let mut all = PACE.lock().unwrap_or_else(|p| p.into_inner());
    match all.iter_mut().find(|(e, _)| e == engine) {
        Some((_, p)) if finished => *p = (*p + pace) / 2.0,
        Some((_, p)) => *p = p.max(pace),
        None => all.push((engine.to_string(), pace)),
    }
}

/// Синтез фразы с повтором дефектного дубля: фиксированный сид — одна попытка, случайный — до трёх. Первая идёт на
/// запрошенных настройках (низкая температура у некоторых голосов звучит лучше всего), а повтор — на рекомендуемых
/// дефолтах движка: на совсем низкой температуре движок уходит за конец фразы каждый раз. Фраза, которая звучит вслух
/// по мере синтеза (агент говорит), — одна попытка, принятая и с дефектом: её уже услышали, повтор прозвучал бы второй раз.
pub fn synth(engine: &Tts, req: &Request) -> Result<Synth, String> {
    synth_for(engine, req, Operation::Synth)
}

impl Tts {
    pub(crate) fn synth_converted(&self, mut request: Request<'_>, project: &str, block: &str,
        selection: &super::profiles::ProfileSelection, release: &str, generation: &str,
        reference: super::profiles::slots::Recording,
        probe: impl Fn() -> Result<Vec<Value>, String> + Send + Sync + 'static,
    ) -> Result<Synth, String> {
        use super::profiles::slots::{self, Live};
        if request.live.is_some() || crate::jobs::current().is_some_and(|job| job.probe) {
            return Err("unsupported_mode".into());
        }
        let rows = probe()?;
        let row = rows.iter().find(|row| row["route_id"] == selection.route_id).ok_or("unavailable")?;
        if row["release_id"] != release || row["generation"] != generation
            || row["task"] != "vc" || row["mode"] != "streaming" {
            return Err("unavailable".into());
        }
        let bound = slots::resolve::<Live>("meanvc2", &rows, selection, None)?.ok_or("missing_contract")?;
        let selected = selection.clone();
        let conversion = slots::ConversionStream::open(bound, &rows, reference, move |prior| {
            let fresh = probe().map_err(|_| "unavailable")?;
            let route = fresh.iter().find(|row| row["route_id"] == selected.route_id).ok_or("unavailable")?;
            if route["profile_stage"] != "live" || route["profile_slug"] != "meanvc2"
                || route["selectable"] != true || !route["pendingTargetId"].is_null()
                || route["restartRequired"] == true {
                return Err("unavailable");
            }
            slots::resolve::<Live>("meanvc2", &fresh, &selected, Some(prior))
                .map_err(|_| "unavailable")?.ok_or("missing_contract")?;
            Ok(())
        }, &crate::jobs::cancelled)?;
        let phrase = Arc::new(crate::speech::stream::Phrase::converted(project, block, conversion));
        request.live = Some(phrase.clone());
        let result = synth(self, &request);
        phrase.end(result.is_ok());
        result
    }
}

pub(crate) fn synth_for(engine: &Tts, req: &Request, operation: Operation) -> Result<Synth, String> {
    if matches!(&engine.0.engine, Voice::Voxcpm(_)) && req.params.voxcpm_adapter.id().is_some() {
        return Err("native_voxcpm_route_required".into());
    }
    let probe = matches!(operation, Operation::Transfer(_)) || crate::jobs::current().is_some_and(|job| job.probe);
    let conversion = req.live.as_ref().and_then(|phrase| phrase.conversion.as_ref());
    if probe && conversion.is_some() { return Err("unsupported_mode".into()); }
    let take = synth_attempts(engine, req, operation, probe, None).map_err(|error| {
        if let Some(vc) = conversion {
            vc.cancel();
            if !crate::jobs::cancelled() && !error.starts_with(ENGINE_STUCK) {
                if let Some(reason) = vc.failure() { return reason.to_string(); }
            }
        }
        error
    })?;
    #[cfg(speech_profile = "index_tail")]
    if let HostKey::IndexTail { profile, .. } = &engine.0.key { profile.verify()?; crate::jobs::check_cancelled()?; }
    if let HostKey::Audio8 { profile: Some(session), .. } = &engine.0.key {
        session.verify()?;
        crate::jobs::check_cancelled()?;
    }
    if probe {
        crate::jobs::check_cancelled()?;
        if let Some(live) = &req.live {
            live.chunk(&take.samples, take.sr as u32);
        }
    }
    Ok(take)
}

pub(crate) fn transfer_limit(engine: &str, req: &Request) -> u32 {
    if engine == models::DRAMA_TTS {
        drama_frames(expected_secs(req.text, req.lang), req.params.max_tokens)
    } else {
        speech_limit(req, req.text.chars().filter(|c| c.is_alphanumeric()).count())
    }
}

fn speech_limit(req: &Request, chars: usize) -> u32 {
    if req.params.max_tokens > 0 {
        return req.params.max_tokens;
    }
    token_cap(chars, pace_lang(req.text, req.lang))
}

pub(crate) fn synth_fixture(engine: &Tts, req: &Request, operation: Operation, permit: &Permit) -> Result<Synth, String> {
    if req.live.as_ref().is_some_and(|phrase| phrase.conversion.is_some()) {
        return Err("unsupported_mode".into());
    }
    if !matches!(&engine.0.key, HostKey::Drama(key, _) if key == &permit.build().key)
        || !matches!(operation, Operation::Block { phrase: 1, joined: false })
    {
        return Err(t!("render-model-changed"));
    }
    permit.check_request(req)?;
    synth_attempts(engine, req, operation, true, Some(permit))
}

fn synth_attempts(engine: &Tts, req: &Request, operation: Operation, probe: bool, fixture: Option<&Permit>) -> Result<Synth, String> {
    req.params.checked()?;
    let expected = expected_secs(req.text, req.lang);
    let chars = req.text.chars().filter(|c| c.is_alphanumeric()).count();
    let cap = speech_limit(req, chars) as usize;
    let profile = req.params.model_profile.as_ref();
    if profile.is_some() {
        let audio8 = matches!(&engine.0.key, HostKey::Audio8 { profile: Some(_), .. });
        #[cfg(speech_profile = "index_tail")]
        let index = matches!(&engine.0.key, HostKey::IndexTail { .. });
        #[cfg(not(speech_profile = "index_tail"))]
        let index = false;
        if (!audio8 && !index) || req.preset.is_some() || req.instruct.is_some() {
            return Err("unsupported_mode".into());
        }
        if audio8 && (req.ref_wav.is_none() || req.ref_text.is_none_or(|text| text.trim().is_empty())) {
            return Err("reference_text_required".into());
        }
        if index && req.ref_wav.is_none() { return Err("reference_missing".into()); }
    }
    let requested_seed = match profile.and_then(|p| p.request.get("seed")) {
        Some(super::profiles::Parameter::Integer(seed)) => Some(*seed),
        _ => None,
    };
    let fixed = requested_seed.is_some() || req.params.seed_mode != "random";
    let aloud = played_aloud(&req.live) || req.live.as_ref().is_some_and(|phrase| phrase.conversion.is_some());
    let tries = if fixed || aloud || probe { 1 } else { 3 };
    let mut defects = Vec::new();
    let mut kept = Candidates::default();
    let mark = req.live.as_ref().map(|live| live.mark());
    let mut latest = 0;
    for attempt in 0..tries {
        let seed = requested_seed.unwrap_or_else(|| {
            (if fixed { req.params.seed } else { req.fresh_seed.wrapping_add(attempt as u64 * 7919) }) % SEED_RANGE
        });
        // the first attempt keeps the asked sampling; a retry falls back to the engine's recommended sampling (#18).
        let p = if attempt == 0 { req.params } else { req.recommended };
        let temperature = p.temperature;
        let opts = json!({
            "temperature": temperature,
            "top_k": p.top_k,
            "top_p": p.top_p,
            "max_tokens": cap,
            "allow_incomplete_generation": !probe,
            "seed": seed,
        })
        .to_string();
        let call = Call {
            fixture: fixture.map(|permit| (permit.build().clone(), req.text.to_owned())),
            mat3: req.params.mat3.clone(),
            profile: profile.cloned(),
            text: req.text.to_string(),
            lang: req.lang.to_string(),
            ref_wav: req.ref_wav.map(Path::to_path_buf),
            ref_text: req.ref_text.map(str::to_string),
            preset: req.preset.map(str::to_string),
            instruct: req.instruct.map(str::to_string),
            opts,
            drama: drama::Params { temperature: temperature as f32, top_k: p.top_k as i32, top_p: p.top_p as f32, seed, max_new: drama_frames(expected, req.params.max_tokens) },
            max_tokens: req.params.max_tokens,
            steps: req.params.steps,
            speed: req.params.speed,
            seed,
        };
        crate::jobs::check_cancelled()?;
        latest = attempt;
        if attempt > 0 {
            if let (Some(live), Some(mark)) = (&req.live, mark) {
                live.rewind(mark);
            }
        }
        let pace_key = format!("{}:{}", engine.name(), acpp::backend_key(engine.0.backend));
        let mut timing = engine.0.attempt(guard_timeout(&pace_key, expected));
        timing.single_shot |= aloud || probe;
        timing.owner = Some(Arc::downgrade(&engine.0));
        let timing = Arc::new(timing);
        // A probe must not publish a prefix of a response that may still fail.
        let live = if probe { None } else { req.live.clone() };
        let ran = run_guarded(engine, call, timing.clone(), live, operation, attempt > 0);
        let elapsed = timing.elapsed();
        if ran.is_ok() && matches!(operation, Operation::Block { .. }) {
            use crate::app::hub::device::{self, Model};
            let model = match &engine.0.engine {
                Voice::Higgs(_) => Some(Model::Higgs),
                Voice::Drama(_) => Some(Model::Drama),
                Voice::Supertonic(_) => Some(Model::Supertonic),
                Voice::Audio8(_) => Some(Model::Audio8),
                #[cfg(speech_profile = "index_tail")]
                Voice::IndexTail(_) => Some(Model::IndexTts2),
                Voice::Mat3(_) => Some(Model::Mat3),
                Voice::Voxcpm(_) => Some(Model::Voxcpm),
                Voice::Qwen(_) if matches!(&engine.0.key,
                    HostKey::Model(self::Model { talker: Talker::Qwen { stress: true, .. }, .. })) => Some(Model::QwenStress),
                Voice::Qwen(_) => Some(Model::Qwen),
            };
            if let Some(model) = model { device::phrase(model, timing.observed.get().copied().flatten()); }
        }
        let cold = timing.cold.load(std::sync::atomic::Ordering::Acquire);
        tracing::info!(engine = %pace_key, cold, ?elapsed, timeout = ?timing.timeout(), "voicing attempt");
        let ran = ran.and_then(|made| {
            if probe {
                crate::jobs::check_cancelled()?;
                if made.0.is_empty() {
                    return Err(format!("{}: empty speech response", engine.name()));
                }
                if made.1 <= 0 || made.0.iter().any(|s| !s.is_finite()) || made.0.iter().all(|s| *s == 0.0) {
                    return Err(format!("{}: invalid speech response", engine.name()));
                }
                if matches!(engine.0.engine, Voice::Higgs(_)) {
                    check_higgs_length(made.0.len(), made.1, cap)?;
                }
            }
            Ok(made)
        });
        if ran.is_ok() {
            engine.0.completed(&timing);
        }
        if !cold && (ran.is_ok() || elapsed >= timing.timeout()) {
            note_pace(&pace_key, expected, elapsed, ran.is_ok());
        }
        let (mut samples, sr, reference_digest) = match ran {
            Ok(made) => made,
            // a later attempt failing leaves the take an earlier one kept: the block is not left without a voice
            Err(e) if kept.best.is_some() && !e.starts_with(ENGINE_STUCK) && e != crate::jobs::CANCELLED && e != t!("render-model-changed") => {
                tracing::warn!("voicing guard: {} {operation} attempt {} of {tries} failed; keeping the previous take", engine.name(), attempt + 1);
                break;
            }
            Err(e) => return Err(e),
        };
        let seconds = elapsed.as_secs_f64();
        if !aloud && soften_tail_click(&mut samples, sr.max(0) as usize) {
            tracing::info!("voicing: {} ended the take with a click, its last 30 ms are faded out", engine.name());
        }
        if aloud {
            return Ok(Synth { samples, sr, seed, temperature, defects, seconds, flawed: None, reference_digest });
        }
        match defect(&samples, sr, chars, pace_lang(req.text, req.lang), req.pace, 0.0) {
            None => return Ok(Synth { samples, sr, seed, temperature, defects, seconds, flawed: None, reference_digest }),
            Some(kind) => {
                // each rejected take is named in the log with what it was measured by: a guard that turns takes away
                // without a trace cannot be told from a broken engine
                let (ratio, jump) = tail_click(&samples, sr.max(0) as usize);
                tracing::warn!(
                    "voicing guard: {} take {} of {tries} rejected as {kind}: {:.2} s for {chars} chars (limits {:.2}..{:.2} s), tail step {jump:.4} at ratio {ratio:.1}, seed {seed}, temperature {temperature}",
                    engine.name(),
                    attempt + 1,
                    samples.len() as f64 / sr.max(1) as f64,
                    chars as f64 * CUTOFF_PER_CHAR * req.pace.min(1.0),
                    runaway_secs(chars, pace_lang(req.text, req.lang)) * req.pace.max(1.0),
                );
                defects.push(kind);
                // a take that has speech in it is kept as a candidate: when every attempt is turned away the least
                // damaged one is given with its defects named, instead of leaving the block without a voice
                kept.consider(kind, attempt, Synth { samples, sr, seed, temperature, defects: Vec::new(), seconds, flawed: Some(kind), reference_digest });
            }
        }
    }
    if let Some((_, attempt, mut take)) = kept.best {
        crate::jobs::check_cancelled()?;
        if matches!(engine.0.key, HostKey::Model(_)) {
            engine.admit(req.preset)?;
        }
        if attempt != latest {
            if let (Some(live), Some(mark)) = (&req.live, mark) {
                live.rewind(mark);
                live.chunk(&take.samples, take.sr as u32);
            }
        }
        tracing::warn!("voicing guard: {} gave no clean take in {tries} attempts ({}); the least damaged one is kept", engine.name(), defects.join(", "));
        take.defects = defects;
        return Ok(take);
    }
    Err(t!("tts-defective", defects = defects.iter().map(|d| defect_name(d)).collect::<Vec<_>>().join(", ")))
}

fn check_higgs_length(samples: usize, rate: i32, cap: usize) -> Result<(), String> {
    // Delayed codebooks consume tokens without adding decoded audio.
    let frames = samples as f64 * FRAMES_PER_SEC / f64::from(rate);
    if frames + f64::from(CODEBOOK_DELAY) >= cap as f64 {
        return Err("Higgs: generation reached max_tokens".into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use super::HostSnapshot as RenderSnapshot;

    include!("tts_host/guard_tests.rs");

    #[test]
    #[ignore = "requires the verified Speech Mat-TTS release, installed generations and MAT_WAV"]
    fn mat3_host_real_preview_cancel_retry_and_unload() -> Result<(), String> {
        let root = PathBuf::from(std::env::var("MAT_ROOT").map_err(|e| e.to_string())?);
        let wav = PathBuf::from(std::env::var("MAT_WAV").map_err(|e| e.to_string())?);
        let library = crate::app::models_root(&root);
        let snapshot = RenderSnapshot::capture(&library, mat3::MAT, None)?.ok_or("missing Mat-TTS")?;
        let params = Params { seed_mode: "fixed".into(), seed: 42, ..Default::default() };
        let mut request = Request {
            text: "На воротах висел зам+ок. За рекой начинался лес.", lang: "ru", pace: 1.0,
            ref_wav: None, ref_text: None, preset: None, instruct: None, params: &params,
            recommended: &params, fresh_seed: 42, live: None,
        };
        let preview = |host: &Tts, request: &Request| -> Result<Vec<f32>, String> {
            snapshot.verify(mat3::MAT, None, &host.checked_tag(None)?)?;
            let made = synth(host, request)?;
            assert_eq!((made.seed, made.sr), (42, 24_000));
            assert!(made.samples.iter().all(|s| s.is_finite()));
            assert!(made.samples.iter().any(|s| s.abs() > 0.01));
            Ok(made.samples)
        };
        let host = snapshot.bind(&root, mat3::MAT, None)?;
        let original = preview(&host, &request)?;
        let Voice::Mat3(model) = &host.0.engine else { panic!("wrong engine") };
        let mut deltas = 0;
        let cancelled = model.speak(request.text, "ru", 42, Some(&wav), &params.mat3, |_| {
            deltas += 1;
            host.cancel();
        });
        assert_eq!(deltas, 1);
        assert_eq!(cancelled.unwrap_err(), crate::jobs::CANCELLED);
        request.ref_wav = Some(&wav);
        assert_ne!(preview(&host, &request)?, original);
        drop(host);
        unload();
        request.ref_wav = None;
        let host = snapshot.bind(&root, mat3::MAT, None)?;
        assert_eq!(preview(&host, &request)?.len(), original.len());
        drop(host);
        unload();
        Ok(())
    }

    #[test]
    fn drama_slot_only_publishes_configured_handles_and_isolates_modes() {
        use crate::engines::drama_abi::{tests::mock, Mode};
        let root = tempfile::tempdir().unwrap();
        drama_abi::fixture(root.path());
        let log = std::cell::RefCell::new(Vec::new());
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let gate = OperationGate::default();
        let acquire = |ipa, code| {
            let mode = Mode { ru_ipa_compat: ipa, zh_pinyin: false };
            acquire_drama(&host, &pending, &gate, || Ok(NativeDevice::fixture_cuda()),
                || drama_abi::fixture_capture(root.path(), 4096, mode),
                |prepared| mock(&log, prepared.key.mode, true, code, || Ok(())))
        };
        assert!(acquire(Some(false), 1).is_err());
        assert!(host.lock().unwrap().is_none());
        assert_eq!(log.take(), ["probe", "load", "set:0", "free"]);
        assert!(acquire(Some(true), 1).is_err());
        assert!(host.lock().unwrap().is_none());
        assert_eq!(log.take(), ["probe", "load", "set:1", "free"]);
        for ipa in [None, Some(false), Some(false), Some(true), None] {
            assert_eq!(acquire(ipa, 0).unwrap().engine.speak(), ipa);
        }
        drop(host);
        assert_eq!(log.take(), [
            "load", "speak",
            "probe", "load", "set:0", "free", "speak", "speak",
            "probe", "load", "set:1", "free", "speak",
            "load", "free", "speak", "free",
        ]);
    }

    #[test]
    fn drama_rechecks_generation_and_limit_before_a_warm_hit() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        drama_abi::fixture(root.path());
        drama_abi::fixture(other.path());
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let gate = OperationGate::default();
        let loads = std::cell::Cell::new(0);
        let acquire = |path: &Path, limit, mode| {
            acquire_drama(&host, &pending, &gate, || Ok(NativeDevice::fixture_cuda()),
                || drama_abi::fixture_capture(path, limit, mode),
                |_| {
                    loads.set(loads.get() + 1);
                    Ok(loads.get())
                })
        };
        let plain = drama_abi::Mode::default();
        let zh = drama_abi::Mode { zh_pinyin: true, ..plain };
        let first = acquire(root.path(), 0, plain).unwrap();
        assert_eq!(acquire(root.path(), 0, zh).err().unwrap(), "drama_mode_unsupported");
        assert_eq!(loads.get(), 1);
        let lease = gate.reserve("Drama 3", Operation::Synth).unwrap();
        assert!(acquire(other.path(), 0, plain).err().unwrap().starts_with(ENGINE_STUCK));
        drop(lease);
        assert!(acquire(other.path(), 0, plain).is_err());
        assert!(Arc::ptr_eq(&first, &acquire(root.path(), 0, plain).unwrap()));
        drop(first);
        std::fs::write(models::drama_dll(root.path()), b"other").unwrap();
        assert_eq!(acquire(root.path(), 0, plain).unwrap().engine, 2);
        let layer = root.path().join(models::DRAMA_TTS).join("layer00.safetensors");
        std::fs::rename(&layer, layer.with_extension("old")).unwrap();
        std::fs::write(layer, b"test").unwrap();
        assert_eq!(acquire(root.path(), 0, plain).unwrap().engine, 3);
        assert_eq!(acquire(root.path(), 8192, plain).unwrap().engine, 4);
        assert_eq!(acquire(other.path(), 8192, plain).unwrap().engine, 5);
    }

    #[test]
    fn drama_cancelled_bridge_never_publishes_or_poisons_next_call() {
        let root = tempfile::tempdir().unwrap();
        drama_abi::fixture(root.path());
        let mode = drama_abi::Mode { ru_ipa_compat: Some(true), zh_pinyin: false };
        let log = std::cell::RefCell::new(Vec::new());
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let gate = OperationGate::default();
        let acquire = |stop| {
            let checks = std::cell::Cell::new(0);
            acquire_drama(&host, &pending, &gate, || Ok(NativeDevice::fixture_cuda()),
                || drama_abi::fixture_capture(root.path(), 4096, mode),
                |_| drama_abi::tests::mock(&log, mode, true, 0, || {
                    let index = checks.get();
                    checks.set(index + 1);
                    if index == stop { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }
                }))
        };
        for stop in [0, 1] {
            assert_eq!(acquire(stop).err().unwrap(), crate::jobs::CANCELLED);
            assert!(host.lock().unwrap().is_none());
        }
        assert_eq!(log.take(), ["probe", "load", "set:1", "free"]);
        assert_eq!(acquire(2).unwrap().engine.speak(), Some(true));
        drop(host);
        assert_eq!(log.take(), ["probe", "load", "set:1", "speak", "free"]);
    }

    #[test]
    fn late_drama_result_cannot_replace_plain_after_retirement() {
        let root = tempfile::tempdir().unwrap();
        drama_abi::fixture(root.path());
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let gate = OperationGate::default();
        let acquire = |mode| acquire_drama(&host, &pending, &gate, || Ok(NativeDevice::fixture_cuda()),
            || drama_abi::fixture_capture(root.path(), 4096, mode),
            |prepared| Ok(prepared.key.mode));
        let plain = drama_abi::Mode::default();
        let ipa = drama_abi::Mode { ru_ipa_compat: Some(false), ..plain };
        let old = acquire(ipa).unwrap();
        let worker = old.clone();
        let (release, wait) = mpsc::channel();
        let guard = Guard { timeout: Duration::ZERO, ..test_guard(&gate) };
        let result = guard.run(None, || false, || {}, || retire_if_current(&host, &old), move |_| {
            wait.recv_timeout(TEST_WAIT).unwrap();
            Ok(worker.engine)
        });
        assert!(result.unwrap_err().starts_with(ENGINE_STUCK));
        assert!(host.lock().unwrap().is_none());
        assert!(acquire(plain).err().unwrap().starts_with(ENGINE_STUCK));
        drop(old);
        release.send(()).unwrap();
        let deadline = Instant::now() + TEST_WAIT;
        while gate.available().is_err() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let next = acquire(plain).unwrap();
        assert_eq!(next.engine, plain);
        assert!(Arc::ptr_eq(&next, &acquire(plain).unwrap()));
    }

    #[test]
    fn higgs_transfer_rejects_the_last_decodable_frame_at_the_token_limit() {
        assert!(check_higgs_length(119 * 960, 24000, 128).is_ok());
        assert!(check_higgs_length(120 * 960, 24000, 128).is_err());
        assert!(check_higgs_length(128 * 960, 24000, 128).is_err());
    }

    const TEST_WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn transfer_language_and_transcript_do_not_select_the_qwen_host_or_seed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("active.json"), r#"{"tts_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#).unwrap();
        let dir = qwen_tts::dir(root);
        std::fs::create_dir_all(&dir).unwrap();
        for path in [qwen_tts::talker(root, "Q4_K_M", true).unwrap(), dir.join(qwen_tts::CODEC), dir.join(qwen_tts::STRESS_LORA)] {
            std::fs::write(path, b"fixture").unwrap();
        }
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let audio = [0.25, -0.25];
        for stress in [false, true] {
            let read = || Model::read(root, Talker::Qwen { clone: true, stress }).unwrap();
            let resident = read().bind(&host, &pending, || Ok(stress)).unwrap();
            assert_eq!(resident.engine, stress);
            let id = if stress { qwen_tts::ENGINE_STRESS } else { qwen_tts::ENGINE };
            for (lang, name) in [("ru", "russian"), ("en", "english")] {
                if stress && lang != "ru" {
                    continue;
                }
                for transcript in [None, Some("Source.")] {
                    let warm = read().bind(&host, &pending, || panic!("unexpected reload")).unwrap();
                    assert!(Arc::ptr_eq(&resident, &warm));
                    let say = qwen_tts::Say {
                        text: "Target.", lang, speaker: None, reference: Some((&audio, transcript)),
                        instruct: None, seed: 0, temperature: 0.65, top_k: 23, top_p: 0.8, max_new_tokens: 128,
                    };
                    let sent = super::super::qwen_runtime::tests::transfer_request(stress, &say);
                    assert_eq!(sent.model, id);
                    assert_eq!(sent.input, say.text);
                    assert_eq!(sent.language.as_deref(), Some(name));
                    assert_eq!(sent.reference_text.as_deref(), transcript);
                    assert_eq!(sent.stall, Duration::from_secs(120));
                    let Some(acpp_server::VoiceRef::Wav(wav)) = sent.voice_ref else { panic!("missing cut") };
                    assert_eq!(wav, crate::audio::wavio::encode_wav(&audio, 24000, 1));
                    let mut options = json!({"seed":"0","temperature":0.65f32,"top_k":23,"top_p":0.8f32,"max_tokens":128});
                    if transcript.is_none() {
                        options["x_vector_only_mode"] = json!(true);
                    }
                    assert_eq!(Value::Object(sent.options), options);
                }
            }
        }
    }

    #[test]
    fn qwen_replacement_at_the_same_path_is_cold_and_a_late_stop_cannot_retire_another_device() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("active.json"), r#"{"tts_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#).unwrap();
        let dir = qwen_tts::dir(root);
        std::fs::create_dir_all(&dir).unwrap();
        let path = qwen_tts::talker(root, "Q4_K_M", true).unwrap();
        std::fs::write(&path, b"first").unwrap();
        std::fs::write(dir.join(qwen_tts::CODEC), b"codec").unwrap();
        let read = || Model::read(root, Talker::Qwen { clone: true, stress: false }).unwrap();
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let first = read();
        let resident = first.bind(&host, &pending, || Ok(1)).unwrap();
        let base = Duration::from_secs(45);
        let cold = resident.attempt(base);
        assert_eq!(cold.timeout(), base + Duration::from_secs(WEIGHTS_LOAD_SECS));
        resident.completed(&cold);
        let warm = read().bind(&host, &pending, || panic!("unexpected reload")).unwrap();
        assert!(Arc::ptr_eq(&resident, &warm));
        assert_eq!(warm.attempt(base).timeout(), base);
        std::fs::rename(&path, dir.join("previous")).unwrap();
        std::fs::write(&path, b"other").unwrap();
        assert!(first.admit(&warm).is_err());
        let old = Arc::downgrade(&warm);
        drop(warm);
        drop(resident);
        let next = read();
        let replacement = next.bind(&host, &pending, || Ok(2)).unwrap();
        assert!(old.upgrade().is_none());
        assert_eq!(replacement.attempt(base).timeout(), cold.timeout());
        let mut switched = next.clone();
        // On Apple Silicon even the CPU selection uses the Metal bundle.
        // Never wait on the accelerator pool while retaining its previous owner.
        switched.build = if next.build.backend() == Backend::Cpu { Build::Vulkan } else { Build::Cpu };
        let other = switched.build.backend();
        assert!(!Arc::ptr_eq(pending.pool(next.build.backend()), pending.pool(other)));
        if let Destination::Server(server) = &mut switched.destination {
            server.build = switched.build;
        }
        let key = HostKey::Model(switched);
        let current = load_or_reuse(&host, key.clone(), other, &pending, || Ok(()), || Ok(3)).unwrap();
        assert!(next.admit(&replacement).is_err());
        retire_if_current(&host, &replacement);
        let again = load_or_reuse(&host, key, other, &pending, || Ok(()), || panic!("late stop")).unwrap();
        assert!(Arc::ptr_eq(&current, &again));
        assert_eq!(current.attempt(base).timeout(), cold.timeout());
    }

    #[test]
    fn controlled_stream_uses_the_weight_generation_and_does_not_replay_transport_errors() {
        let gate = OperationGate::default();
        let guard = Guard { name: "Audio8 TTS", gate: None, ..test_guard(&gate) };
        let loaded = Arc::new(());
        for (generation, cold) in [(loaded.clone(), false), (Arc::new(()), true)] {
            let previous = Some(Warm::Server(Arc::downgrade(&loaded)));
            let mut attempt = Attempt::new(guard.timeout, previous);
            attempt.single_shot = true;
            let attempt = Arc::new(attempt);
            let result = guard.run_attempt(attempt.clone(), None, || false, || panic!(), || panic!(), move |_| {
                admitted()?;
                server_session(Some(&generation))?;
                crate::engines::audio8::tests::dropped_stream()
            });
            assert_eq!(result.unwrap_err(), format!("{}reset", acpp::TRANSPORT_ERROR));
            assert_eq!(attempt.cold.load(std::sync::atomic::Ordering::Acquire), cold);
        }
    }

    #[test]
    fn qwen_stop_during_read_rejects_late_samples_and_partial_success() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = AtomicBool::new(false);
        let mut calls = 0;
        let result = super::super::qwen_runtime::tests::controlled_base(&stop, || Ok(()), |_, emit| {
            calls += 1;
            assert_eq!(emit(&[]), acpp_server::Flow::Continue);
            stop.store(true, Ordering::SeqCst);
            assert_eq!(emit(&[0.2]), acpp_server::Flow::Stop);
            Ok(())
        });
        assert_eq!(calls, 1);
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
    }

    #[tokio::test]
    async fn probe_cancellation_closes_a_stalled_vox_body_without_replaying() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (sent, reading) = tokio::sync::oneshot::channel();
        let server = std::thread::spawn(move || {
            let (mut socket, _, _) = acpp::tests::receive(&listener);
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nRIFF").unwrap();
            sent.send(()).unwrap();
            match socket.read(&mut [0]) {
                Ok(0) => {}
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                other => panic!("probe socket remained open: {other:?}"),
            }
        });
        let queue = crate::jobs::JobQueue::new();
        let (id, done) = queue.enqueue_awaitable(crate::jobs::JobMeta::probe(None), Box::new(move |_| {
            let gate = OperationGate::default();
            let guard = Guard { name: "VoxCPM2", gate: None, grace: TEST_WAIT, ..test_guard(&gate) };
            let stop = Arc::new(AtomicBool::new(false));
            let token = stop.clone();
            guard.run(None, crate::jobs::cancelled, || stop.store(true, Ordering::SeqCst), || panic!(), move |_| {
                assert!(single_shot());
                crate::engines::voxcpm::tests::guarded_request(base, &token).map(Value::from)
            })
        })).await.unwrap();
        tokio::time::timeout(TEST_WAIT, reading).await.unwrap().unwrap();
        queue.cancel(&id).await.unwrap();
        let result = tokio::time::timeout(TEST_WAIT, done).await.unwrap().unwrap();
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        server.join().unwrap();
    }

    #[test]
    fn guarded_vox_retries_only_an_ordinary_render_on_a_truncated_response() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::atomic::AtomicBool;
        let gate = OperationGate::default();
        let guard = Guard { name: "VoxCPM2", gate: None, ..test_guard(&gate) };
        for probe in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut socket, _, body) = acpp::tests::receive(&listener);
                let request: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(request["options"]["retry_badcase"], json!(!probe));
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nRIFF").unwrap();
                drop(socket);
                if !probe {
                    let (mut socket, _, _) = acpp::tests::receive(&listener);
                    let wav = crate::audio::wavio::encode_wav(&[0.5; 128], 48_000, 1);
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", wav.len()).unwrap();
                    socket.write_all(&wav).unwrap();
                }
            });
            let mut attempt = Attempt::new(TEST_WAIT, Some(Warm::Local));
            attempt.single_shot = probe;
            let result = guard.run_attempt(Arc::new(attempt), None, || false, || panic!(), || panic!(), move |_| {
                admitted()?;
                crate::engines::voxcpm::tests::guarded_request(base, &AtomicBool::new(false))
            });
            server.join().unwrap();
            if probe {
                assert!(result.unwrap_err().contains(acpp::TRANSPORT_ERROR));
            } else {
                assert_eq!(result, Ok(2));
            }
        }
    }

    #[test]
    fn queued_qwen_unload_is_cold_before_start_and_only_the_last_session_stays_warm() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let resident = load_or_reuse(&host, HostKey::Other("qwen".into()), Backend::Cpu,
            &pending, || Ok(()), || Ok(())).unwrap();
        let guard = Guard { name: "Qwen3-TTS", ..test_guard(&resident.gate) };
        let unloaded = Arc::new(());
        let previous = resident.attempt(guard.timeout);
        *previous.server.lock().unwrap() = Some(Arc::downgrade(&unloaded));
        resident.completed(&previous);
        let mut attempt = resident.attempt(guard.timeout);
        assert_eq!(attempt.timeout(), guard.timeout);
        let epoch = Instant::now();
        let ticks = Arc::new(AtomicU64::new(0));
        let clock = ticks.clone();
        attempt.now = Arc::new(move || epoch + Duration::from_secs(clock.load(Ordering::SeqCst)));
        let attempt = Arc::new(attempt);
        let budget = guard.timeout + Duration::from_secs(WEIGHTS_LOAD_SECS);
        let loaded = Arc::new(());
        let current = loaded.clone();
        guard.run_attempt(attempt.clone(), None, || false, || panic!(), || panic!(), move |_| {
            ticks.store(3600, Ordering::SeqCst);
            drop(unloaded);
            super::super::qwen_runtime::tests::controlled_base(&AtomicBool::new(false), || {
                assert_eq!(remaining(Duration::MAX)?, budget);
                ticks.fetch_add(30, Ordering::SeqCst);
                server_session(Some(&current))
            }, |request, _| {
                assert_eq!(request.stall, budget - Duration::from_secs(30));
                Ok(())
            })
        }).unwrap();
        resident.completed(&attempt);
        let replacement = Arc::new(());
        for (first, last, cold) in [
            (loaded.clone(), loaded.clone(), false),
            (loaded, replacement.clone(), true),
            (replacement.clone(), replacement.clone(), false),
        ] {
            let attempt = Arc::new(resident.attempt(guard.timeout));
            guard.run_attempt(attempt.clone(), None, || false, || panic!(), || panic!(), move |_| {
                admitted()?;
                server_session(Some(&first))?;
                server_session(Some(&last))
            }).unwrap();
            assert_eq!(attempt.timeout(), if cold { budget } else { guard.timeout });
            resident.completed(&attempt);
        }
    }

    #[test]
    fn queued_qwen_start_and_empty_stream_spend_one_deadline() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let gate = OperationGate::default();
        let guard = Guard { name: "Qwen3-TTS", gate: None, grace: TEST_WAIT, ..test_guard(&gate) };
        let ticks = Arc::new(AtomicU64::new(0));
        let now = ticks.clone();
        let epoch = Instant::now();
        let mut attempt = Attempt::new(guard.timeout, None);
        attempt.now = Arc::new(move || epoch + Duration::from_secs(now.load(Ordering::SeqCst)));
        let attempt = Arc::new(attempt);
        let budget = attempt.timeout();
        let stop = Arc::new(AtomicBool::new(false));
        let token = stop.clone();
        let (cancel, cancelled) = mpsc::channel();
        let result = guard.run_attempt(attempt.clone(), None, || false, || {
            if !stop.swap(true, Ordering::SeqCst) {
                cancel.send(()).unwrap();
            }
        }, || panic!("cooperative timeout retired the host"), move |_| {
            ticks.store(3600, Ordering::SeqCst);
            super::super::qwen_runtime::tests::controlled_base(&token, || {
                assert_eq!(remaining(Duration::from_secs(60))?, budget);
                ticks.fetch_add(40, Ordering::SeqCst);
                Ok(())
            }, |request, emit| {
                assert_eq!(request.stall, budget - Duration::from_secs(40));
                for spent in 40..budget.as_secs() {
                    assert_eq!(remaining(Duration::from_secs(120))?, budget - Duration::from_secs(spent));
                    assert_eq!(emit(&[]), acpp_server::Flow::Continue);
                    ticks.fetch_add(1, Ordering::SeqCst);
                }
                cancelled.recv_timeout(TEST_WAIT).unwrap();
                assert!(remaining(Duration::from_secs(120)).is_err());
                assert_eq!(emit(&[0.2]), acpp_server::Flow::Stop);
                Ok(())
            })
        });
        assert!(stop.load(Ordering::SeqCst));
        assert_eq!(attempt.elapsed(), budget);
        assert!(result.unwrap_err().contains("synth phrase #7"));
    }

    fn higgs_project(root: &Path) -> crate::speech::SpeechPaths {
        crate::speech::SpeechPaths {
            repo_root: root.into(), workspace: root.join("projects"),
            voices_dir: root.join("voices"), models_root: root.into(),
        }
    }

    #[test]
    fn higgs_prepared_series_rejects_replacement_even_after_key_refresh_and_restore() {
        let root = tempfile::tempdir().unwrap();
        higgs_project(root.path()).assert_prepared_higgs_conflict(&acpp::tests::higgs_fixture(root.path()));
    }

    #[test]
    fn higgs_repair_rejects_transient_sidecar_replacement_before_write() {
        crate::speech::SpeechPaths::assert_higgs_repair_conflict();
    }

    #[test]
    fn higgs_voice_rename_preserves_the_original_version() {
        let root = tempfile::tempdir().unwrap();
        higgs_project(root.path()).assert_higgs_remap(&acpp::tests::higgs_fixture(root.path()));
    }

    #[test]
    fn higgs_import_cannot_relabel_verified_audio_after_replacement() {
        let root = tempfile::tempdir().unwrap();
        higgs_project(root.path()).assert_higgs_import(&acpp::tests::higgs_fixture(root.path()));
    }

    #[test]
    fn higgs_disappearance_does_not_change_voxcpm_project_keys() {
        let root = tempfile::tempdir().unwrap();
        HIGGS_READS.set(0);
        higgs_project(root.path()).assert_voxcpm_key(&acpp::tests::higgs_fixture(root.path()));
        assert_eq!(HIGGS_READS.get(), 0);
    }

    #[tokio::test]
    async fn higgs_partial_failure_completes_only_the_failed_live_phrase() {
        let root = tempfile::tempdir().unwrap();
        higgs_project(root.path()).assert_higgs_partial_failure().await;
    }

    #[test]
    fn qwen_snapshot_checks_the_warm_talker_device_and_files_on_every_attempt() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = qwen_tts::dir(root);
        fs::create_dir_all(&dir).unwrap();
        for name in [qwen_tts::CODEC, qwen_tts::STRESS_LORA, qwen_tts::LIBRARY] {
            fs::write(dir.join(name), b"marker").unwrap();
        }
        let select = |quant, backend| {
            fs::write(root.join("active.json"), json!({"qwen_tts_quant":quant, "tts_backend":backend}).to_string()).unwrap();
        };
        for clone in [true, false] {
            for quant in ["Q4_K_M", "Q8_0"] {
                fs::write(qwen_tts::talker(root, quant, clone).unwrap(), b"marker").unwrap();
            }
        }
        for (id, preset, clone, stress) in [
            (qwen_tts::ENGINE, None, true, false),
            (qwen_tts::ENGINE, Some("ryan".to_string()), false, false),
            (qwen_tts::ENGINE_STRESS, None, true, true),
        ] {
            select("Q4_K_M", "cpu");
            let capture = || RenderSnapshot::capture(root, id, preset.clone()).unwrap().unwrap().into_versioned();
            let snapshot = capture();
            assert_eq!(snapshot.model.talker, Talker::Qwen { clone, stress });
            assert_eq!(snapshot.tag(), format!("{id}:Q4_K_M"));
            let pending = PendingUnloads::default();
            let host = Mutex::new(None);
            let warm = snapshot.model.bind(&host, &pending, || Ok(1)).unwrap();
            let reuse = || snapshot.model.bind(&host, &pending, || panic!("unexpected load"));
            assert!(Arc::ptr_eq(&warm, &reuse().unwrap()));
            let generated = std::cell::Cell::new(0);
            let speak = |choice: &VersionedSnapshot| -> Result<(), String> {
                choice.model.admit(&warm)?;
                generated.set(generated.get() + 1);
                Ok(())
            };
            speak(&snapshot).unwrap();
            snapshot.verify(id, preset.clone(), &snapshot.tag()).unwrap();
            if !stress {
                let other = RenderSnapshot::capture(root, id, clone.then(|| "ryan".into())).unwrap().unwrap().into_versioned();
                assert_eq!(other.tag(), snapshot.tag());
                assert!(speak(&other).is_err());
            }
            if !clone {
                assert!(snapshot.verify(id, Some("serena".into()), &snapshot.tag()).is_err());
            }
            select("Q4_K_M", "vulkan");
            assert_eq!(speak(&snapshot).is_ok(), Build::for_this_mac().is_some());
            select("Q4_K_M", "cpu");
            let missing = if stress { dir.join(qwen_tts::STRESS_LORA) } else { snapshot.model.path.clone() };
            fs::remove_file(&missing).unwrap();
            assert!(reuse().is_err());
            assert!(speak(&snapshot).is_err());
            assert!(snapshot.verify(id, preset.clone(), &snapshot.tag()).is_err());
            fs::write(missing, b"restored").unwrap();
            select("Q8_0", "cpu");
            assert!(speak(&snapshot).is_err());
            assert!(reuse().is_err());
            let next = capture();
            assert!(speak(&next).is_err());
            assert_eq!(generated.get(), if Build::for_this_mac().is_some() { 2 } else { 1 });
            assert!(snapshot.verify(id, preset.clone(), &snapshot.tag()).is_err());
            drop(warm);
            let new_voice = next.model.bind(&host, &pending, || Ok(2)).unwrap();
            next.model.admit(&new_voice).unwrap();
            next.verify(id, preset, &next.tag()).unwrap();
            assert_eq!(new_voice.engine, 2);
        }
    }

    #[test]
    fn higgs_window_checks_weights_without_resolving_the_gpu() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let window = || crate::engines::for_window(root).into_iter().find(|e| e.id == acpp::HIGGS).unwrap();
        HIGGS_READS.set(0);
        std::fs::write(root.join("active.json"), json!({"tts_backend":"gpu","higgs_model":dir}).to_string()).unwrap();
        assert!(window().unavailable.is_none());
        std::fs::remove_file(dir.join("tokenizer.json")).unwrap();
        assert!(window().unavailable.is_some());
        std::fs::write(root.join("active.json"), json!({"tts_backend":"gpu","tts":"q6_k"}).to_string()).unwrap();
        assert!(window().unavailable.is_none());
        std::fs::write(root.join("active.json"), json!({"tts_backend":"gpu","tts":"q8_0"}).to_string()).unwrap();
        assert!(window().unavailable.is_some());
        assert_eq!(HIGGS_READS.get(), 0);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn higgs_explicit_vulkan_overrides_global_gpu_for_cold_and_warm_renders() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        acpp::tests::higgs_fixture(root);
        std::fs::write(root.join("active.json"), json!({
            "local_backend":"gpu", "tts_backend":"vulkan", "tts":"q6_k"
        }).to_string()).unwrap();
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let capture = || RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        let first = capture();
        assert!(first.model.build == Build::Vulkan);
        assert!(matches!(&first.model.destination, Destination::Server(place) if place.build == Build::Vulkan));
        let warm = first.model.bind(&host, &pending, || Ok(1)).unwrap();
        let second = capture();
        let reused = second.model.bind(&host, &pending, || panic!("reloaded an unchanged Vulkan voice")).unwrap();
        assert!(Arc::ptr_eq(&warm, &reused));
    }

    #[test]
    fn higgs_stale_binding_preserves_unrelated_resident() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let snapshot = RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let unrelated = load_or_reuse(&host, HostKey::Other(acpp::SUPERTONIC.into()), Backend::Cpu,
            &pending, || Ok(()), || Ok(17)).unwrap();
        let weak = Arc::downgrade(&unrelated);
        drop(unrelated);
        std::fs::remove_file(dir.join("voice.GgUf")).unwrap();
        let result = snapshot.model.bind_watched(&host, &pending, snapshot.watch.as_ref(), || panic!("loaded stale weights"));
        assert_eq!(result.err().unwrap(), t!("render-model-changed"));
        let resident = weak.upgrade().expect("stale binding evicted Supertonic");
        assert!(resident.retired.get().is_none());
        assert!(Arc::ptr_eq(&resident, &host.lock().unwrap().as_ref().unwrap().current));
    }

    #[test]
    fn higgs_warm_admission_reuses_capture_but_publication_rechecks_content() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        HIGGS_READS.set(0);
        let snapshot = RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        let watch = snapshot.watch.as_ref();
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let first = snapshot.model.bind_watched(&host, &pending, watch, || Ok(1)).unwrap();
        let warm = snapshot.model.bind_watched(&host, &pending, watch, || panic!("reloaded")).unwrap();
        assert!(Arc::ptr_eq(&first, &warm));
        snapshot.model.admit_watched(&warm, snapshot.watch.as_deref()).unwrap();
        assert_eq!(HIGGS_READS.get(), 1);
        snapshot.verify(acpp::HIGGS, None, &snapshot.tag()).unwrap();
        assert_eq!(HIGGS_READS.get(), 1, "publication must not reread weights under the project lock");
        let selection = root.join("active.json");
        let saved = std::fs::read(&selection).unwrap();
        std::fs::write(&selection, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(snapshot.verify(acpp::HIGGS, None, &snapshot.tag()).unwrap_err(), t!("render-model-changed"));
        std::fs::write(&selection, saved).unwrap();
        std::fs::write(dir.join("chat_template.jinja"), "b").unwrap();
        assert!(snapshot.model.admit_watched(&warm, snapshot.watch.as_deref()).is_err());
        assert!(snapshot.verify(acpp::HIGGS, None, &snapshot.tag()).is_err());
        std::fs::write(dir.join("chat_template.jinja"), "a").unwrap();
        assert!(snapshot.model.admit_watched(&warm, snapshot.watch.as_deref()).is_err());
        assert!(snapshot.verify(acpp::HIGGS, None, &snapshot.tag()).is_err());
        assert!(snapshot.model.bind_watched(&host, &pending, watch, || panic!("reloaded")).is_err());
        assert!(host.lock().unwrap().is_none());
        assert!(warm.retired.get().is_some());
        assert_eq!(HIGGS_READS.get(), 1, "a broken observer must not accept a restored digest");
        drop(first);
        drop(warm);
        let restored = RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        assert_eq!(restored.tag(), snapshot.tag());
        let next = restored.model.bind_watched(&host, &pending, restored.watch.as_ref(), || Ok(2)).unwrap();
        assert_eq!(next.engine, 2);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn higgs_readiness_requires_observable_inputs_and_recovers_without_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let weights = dir.join("voice.GgUf");
        let writer = std::fs::File::options().write(true).open(&weights).unwrap();
        HIGGS_READS.set(0);
        assert!(models::custom_higgs::status(&models::try_load_selection(root).unwrap()).is_none());
        assert!(higgs_unavailable(root).is_some());
        assert!(!acpp::higgs_gguf(root).is_file());
        assert!(higgs_version(root).is_err());
        assert!(RenderSnapshot::capture(root, acpp::HIGGS, None).is_err());
        assert_eq!(HIGGS_READS.get(), 0);
        drop(writer);
        assert!(higgs_unavailable(root).is_none());
        assert_eq!(acpp::higgs_gguf(root), weights);
        assert_eq!(HIGGS_READS.get(), 0);
        assert!(RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().is_some());
        std::fs::write(root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        assert!(higgs_unavailable(root).is_none());
        assert_eq!(higgs_version(root).unwrap(), "q6_k");
    }

    #[test]
    fn higgs_cold_preflight_releases_the_only_async_worker() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
        runtime.block_on(runtime.spawn(async {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            acpp::tests::higgs_fixture(root);
            let (send, receive) = std::sync::mpsc::channel();
            let other = tokio::spawn(async move { send.send(()).unwrap() });
            blocking_higgs_read(|| receive.recv_timeout(TEST_WAIT).expect("scheduler stalled during digest"));
            other.await.unwrap();
            HIGGS_READS.set(0);
            let window = crate::engines::for_window(root);
            assert!(window.iter().find(|engine| engine.id == acpp::HIGGS).unwrap().unavailable.is_none());
            assert_eq!(HIGGS_READS.get(), 0);
            let version = higgs_version(root).unwrap();
            assert!(version.starts_with("custom-"));
            assert_eq!(higgs_version(root).unwrap(), version);
            assert_eq!(HIGGS_READS.get(), 1);
        })).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn higgs_shared_dirty_mapping_never_reuses_job_key() {
        use std::os::fd::AsRawFd;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let host = Mutex::new(None::<Slot<()>>);
        let job = Arc::new(());
        for name in ["voice.GgUf", "chat_template.jinja"] {
            let file = std::fs::File::options().read(true).write(true).open(dir.join(name)).unwrap();
            let len = file.metadata().unwrap().len() as usize;
            let mapping = unsafe {
                libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED, file.as_raw_fd(), 0)
            };
            assert_ne!(mapping, libc::MAP_FAILED);
            drop(file);
            // Dirty the page before capture: a later store need not update ctime.
            let last = unsafe { mapping.cast::<u8>().add(len - 1) };
            unsafe { last.write_volatile(b'a') };
            let mut cached = None;
            let key = |cache: &mut Option<JobHiggsKey<()>>| {
                job_higgs_version(root, &host, KeyOwner::Job(Arc::downgrade(&job)),
                    cache, acpp::HiggsWatch::shared_fixture)
            };
            let snapshot = VersionedSnapshot {
                model: Model::selected_higgs(root).unwrap(), preset: None,
                watch: Some(acpp::HiggsWatch::shared_fixture(&dir).unwrap()),
            };
            let tag = snapshot.tag();
            snapshot.verify(acpp::HIGGS, None, &tag).unwrap();
            HIGGS_READS.set(0);
            let first = key(&mut cached).unwrap();
            assert!(cached.is_none());
            unsafe { last.write_volatile(b'b') };
            let changed = key(&mut cached).unwrap();
            unsafe { last.write_volatile(b'a') };
            let restored = key(&mut cached).unwrap();
            assert_eq!(HIGGS_READS.get(), 3);
            unsafe { last.write_volatile(b'b') };
            assert_eq!(snapshot.verify(acpp::HIGGS, None, &tag).unwrap_err(), t!("render-model-changed"));
            unsafe { last.write_volatile(b'a') };
            assert_eq!(unsafe { libc::munmap(mapping, len) }, 0);
            assert_ne!(first, changed, "{name}");
            assert_eq!(first, restored);
        }
    }

    #[test]
    fn higgs_cold_listing_reuses_only_this_blocking_tasks_verified_version() {
        let runtime = tokio::runtime::Builder::new_current_thread().max_blocking_threads(1).build().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        for iteration in 0..2 {
            let paths = crate::speech::SpeechPaths {
                repo_root: root.into(), workspace: root.join("projects"),
                voices_dir: root.join("voices"), models_root: root.into(),
            };
            let file = dir.join("voice.GgUf");
            runtime.block_on(runtime.spawn_blocking(move || {
                assert!(crate::jobs::current().is_none());
                HIGGS_READS.set(0);
                let first = paths.higgs_listing_key("First");
                let capture = || RenderSnapshot::capture(&paths.models_root, acpp::HIGGS, None);
                let prepared = capture().unwrap().unwrap();
                for i in 0..8 {
                    paths.higgs_listing_key(&format!("Book {i}"));
                    let phrase = capture().unwrap().unwrap();
                    assert_eq!(phrase.tag(), prepared.tag());
                    phrase.verify(acpp::HIGGS, None, &prepared.tag()).unwrap();
                }
                assert_eq!(HIGGS_READS.get(), 1);
                let time = file.metadata().unwrap().modified().unwrap();
                std::fs::write(&file, if iteration == 0 { "GGUFb" } else { "GGUFa" }).unwrap();
                std::fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
                assert_eq!(capture().unwrap_err(), t!("render-model-changed"));
                assert_ne!(paths.higgs_listing_key("First"), first);
                assert_ne!(capture().unwrap().unwrap().tag(), prepared.tag());
                assert_eq!(HIGGS_READS.get(), 2);
            })).unwrap();
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn higgs_mixed_admission_and_qc_retain_protected_weights_after_retirement() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let job = Arc::new(());
        let mut cached = None;
        let key = |cache: &mut Option<JobHiggsKey<()>>| {
            job_higgs_version(root, &host, KeyOwner::Job(Arc::downgrade(&job)),
                cache, acpp::HiggsWatch::mixed_fixture)
        };
        let watch = acpp::HiggsWatch::mixed_fixture(&dir).unwrap();
        HIGGS_READS.set(0);
        let model = Model::read_observed(root, Talker::Higgs, Some(&watch)).unwrap();
        assert_eq!(HIGGS_READS.get(), 1);
        let resident = model.bind_watched(&host, &pending, Some(&watch), || Ok(1)).unwrap();
        let warm = model.bind_watched(&host, &pending, Some(&watch), || panic!("reload")).unwrap();
        assert!(Arc::ptr_eq(&resident, &warm));
        assert_eq!(key(&mut cached).unwrap(), model.quant);
        assert!(cached.is_some());
        drop(warm);
        drop(resident);
        drop(host.lock().unwrap().take());
        for _ in 0..10 {
            assert_eq!(key(&mut cached).unwrap(), model.quant);
        }
        assert_eq!(HIGGS_READS.get(), 1);
        let sidecar = dir.join("chat_template.jinja");
        let time = sidecar.metadata().unwrap().modified().unwrap();
        std::fs::write(&sidecar, "b").unwrap();
        std::fs::File::options().write(true).open(&sidecar).unwrap().set_modified(time).unwrap();
        assert_ne!(key(&mut cached).unwrap(), model.quant);
        assert_eq!(HIGGS_READS.get(), 2);
    }

    #[test]
    #[cfg(unix)]
    fn higgs_job_digest_is_bound_to_the_observed_alias_target() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let other = tempfile::tempdir().unwrap();
        let replacement = acpp::tests::higgs_fixture(other.path());
        std::fs::write(replacement.join("voice.GgUf"), "GGUFb").unwrap();
        let expected = models::higgs_source(root).unwrap().1;
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        std::fs::write(root.join("active.json"), serde_json::json!({"higgs_model":alias}).to_string()).unwrap();
        let watch = acpp::HiggsWatch::new(&alias).unwrap();
        let host = Mutex::new(None::<Slot<()>>);
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&replacement, &alias).unwrap();
        let result = higgs_key_source(root, &host, &alias, &watch);
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        assert_eq!(result.unwrap_err(), t!("render-model-changed"));
        assert_eq!(higgs_key_source(root, &host, &alias, &watch).unwrap().1, expected);
    }

    #[test]
    fn higgs_prepared_attempt_losing_a_required_input_reports_conflict() {
        for file in ["voice.GgUf", "config.json", "tokenizer.json"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let dir = acpp::tests::higgs_fixture(root);
            let paths = crate::speech::SpeechPaths {
                repo_root: root.into(), workspace: root.join("projects"),
                voices_dir: root.join("voices"), models_root: root.into(),
            };
            let (_, prepared, attempt) = paths.higgs_test_keys();
            assert_eq!(attempt.unwrap(), prepared);
            std::fs::remove_file(dir.join(file)).unwrap();
            let (_, offline, attempt) = paths.higgs_test_keys();
            assert_ne!(offline, prepared);
            assert_eq!(attempt.unwrap_err(), t!("render-model-changed"));
            assert!(higgs_unavailable(root).is_some());
        }
    }

    #[test]
    fn higgs_fixed_preview_versions_are_independent_of_custom_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let weights = acpp::tests::higgs_fixture(root).join("voice.GgUf");
        HIGGS_READS.set(0);
        for version in [Some("GGUFa"), Some("GGUFb"), None] {
            match version {
                Some(bytes) => std::fs::write(&weights, bytes).unwrap(),
                None => std::fs::remove_file(&weights).unwrap(),
            }
            for (id, tag) in [
                (crate::engines::supertonic::ENGINE, format!("{}:int8", crate::engines::supertonic::ENGINE)),
                (crate::engines::audio8::ENGINE, format!("{}:q8_0", crate::engines::audio8::ENGINE)),
                (models::DRAMA_TTS, models::DRAMA_TTS.to_owned()),
            ] {
                let selected = RenderSnapshot::capture(root, id, None).unwrap().unwrap();
                assert_eq!(selected.tag(), tag);
                selected.verify(id, None, &tag).unwrap();
                assert!(selected.verify(acpp::HIGGS, None, &tag).is_err());
            }
        }
        assert_eq!(HIGGS_READS.get(), 0);
    }

    #[test]
    fn higgs_cached_key_reconciles_clear_and_switch_after_input_validation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let other = tempfile::tempdir().unwrap();
        let replacement = acpp::tests::higgs_fixture(other.path());
        let settings = models::try_load_selection(root).unwrap();
        let host = Mutex::new(None::<Slot<()>>);
        let job = Arc::new(());
        let mut cached = None;
        let version = job_higgs_version(root, &host, KeyOwner::Job(Arc::downgrade(&job)),
            &mut cached, acpp::HiggsWatch::new).unwrap();
        let key = cached.unwrap();
        assert_eq!(confirm_higgs_key(root, &settings, version.clone()).unwrap(), version);
        for selection in [json!({"tts":"q6_k"}), json!({"higgs_model":replacement})] {
            std::fs::write(root.join("active.json"), selection.to_string()).unwrap();
            assert!(key.watch.key_matches(&dir, &version).unwrap());
            assert_eq!(confirm_higgs_key(root, &settings, version.clone()).unwrap_err(), t!("render-model-changed"));
        }
        std::fs::write(root.join("active.json"), settings.to_string()).unwrap();
        assert_eq!(confirm_higgs_key(root, &settings, version.clone()).unwrap(), version);
    }

    #[test]
    fn higgs_clear_does_not_validate_the_previous_custom_resident() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        acpp::tests::higgs_fixture(root);
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let selected = RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        let _resident = selected.model.bind_watched(&host, &pending, selected.watch.as_ref(), || Ok(1)).unwrap();
        std::fs::write(root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        // Installed lookup must not even enter the host.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = host.lock().unwrap();
            panic!("poison isolated host");
        }));
        assert!(host.is_poisoned());
        assert_eq!(higgs_version_for(root, &host).unwrap(), "q6_k");
    }

    #[test]
    fn higgs_check_job_keeps_verified_keys_after_voice_retirement() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let job = Arc::new(());
        let mut cached = None;
        let first = RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        let resident = first.model.bind_watched(&host, &pending, first.watch.as_ref(), || Ok(1)).unwrap();
        let weak = Arc::downgrade(&resident);
        drop(resident);
        HIGGS_READS.set(0);
        let mut key = |job: &Arc<()>| job_higgs_version(root, &host, KeyOwner::Job(Arc::downgrade(job)), &mut cached, acpp::HiggsWatch::new);
        let version = key(&job).unwrap();
        assert_eq!(version, first.model.quant);
        drop(first);
        drop(host.lock().unwrap().take());
        assert!(weak.upgrade().is_none());
        for _ in 0..10 {
            assert_eq!(key(&job).unwrap(), version);
        }
        assert_eq!(HIGGS_READS.get(), 0);
        let next = Arc::new(());
        for _ in 0..10 {
            assert_eq!(key(&next).unwrap(), version);
        }
        assert_eq!(HIGGS_READS.get(), 1);
        let file = dir.join("chat_template.jinja");
        let time = file.metadata().unwrap().modified().unwrap();
        std::fs::write(&file, "b").unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
        assert_ne!(key(&next).unwrap(), version);
        assert_eq!(HIGGS_READS.get(), 2);
        std::fs::remove_file(dir.join("voice.GgUf")).unwrap();
        assert!(key(&next).is_err());
    }

    #[test]
    fn higgs_project_keys_reuse_only_the_verified_warm_version() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let paths = crate::speech::SpeechPaths {
            repo_root: root.into(), workspace: root.join("projects"),
            voices_dir: root.join("voices"), models_root: root.into(),
        };
        HIGGS_READS.set(0);
        let (tag, key, attempt) = paths.higgs_test_keys();
        assert_eq!(key, attempt.unwrap());
        assert_eq!(HIGGS_READS.get(), 3, "cold engine_tag, keys_checked and attempt capture");

        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let capture = || RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        let version = || higgs_version_for(root, &host);
        let first = capture();
        assert_eq!(first.tag(), tag);
        first.model.bind_watched(&host, &pending, first.watch.as_ref(), || Ok(1)).unwrap();
        drop(first);
        HIGGS_READS.set(0);
        assert_eq!(format!("higgs:{}", version().unwrap()), tag);
        let next = capture();
        next.model.bind_watched(&host, &pending, next.watch.as_ref(), || panic!("reloaded")).unwrap();
        next.verify(acpp::HIGGS, None, &tag).unwrap();
        assert_eq!(format!("higgs:{}", version().unwrap()), tag);
        assert_eq!(HIGGS_READS.get(), 1, "only capture hashes weights, not publication or surrounding key checks");

        let selection = root.join("active.json");
        let saved = std::fs::read(&selection).unwrap();
        std::fs::write(&selection, r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(version().unwrap(), "q6_k");
        std::fs::write(&selection, saved).unwrap();
        let path = dir.join("voice.GgUf");
        let stamp = path.metadata().unwrap().modified().unwrap();
        std::fs::write(&path, "GGUFb").unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
        let changed = version().unwrap();
        assert_ne!(changed, next.model.quant);
        assert_eq!(changed, capture().model.quant);
        std::fs::remove_file(dir.join("tokenizer.json")).unwrap();
        assert!(version().is_err());
    }

    #[test]
    fn higgs_content_controls_warm_voice_project_attempt_and_publication() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = acpp::tests::higgs_fixture(root);
        let paths = crate::speech::SpeechPaths {
            repo_root: root.into(), workspace: root.join("projects"),
            voices_dir: root.join("voices"), models_root: root.into(),
        };
        let capture = || RenderSnapshot::capture(root, acpp::HIGGS, None).unwrap().unwrap().into_versioned();
        let keys = || {
            let (tag, key, attempt) = paths.higgs_test_keys();
            assert_eq!(key, attempt.unwrap());
            assert_eq!(tag, capture().tag());
            key
        };
        let original = capture();
        let first = keys();
        let pending = PendingUnloads::default();
        let host = Mutex::new(None);
        let warm = original.model.bind(&host, &pending, || Ok(1)).unwrap();
        for file in fs::read_dir(&dir).unwrap() {
            let prepared = capture();
            prepared.verify(acpp::HIGGS, None, &original.tag()).unwrap();
            let path = file.unwrap().path();
            let stamp = path.metadata().unwrap().modified().unwrap();
            let bytes = fs::read(&path).unwrap();
            let mut changed = bytes.clone();
            let index = bytes.iter().rposition(|&b| b == b'a').unwrap();
            changed[index] = b'b';
            let overwrite = |data: &[u8]| {
                fs::write(&path, data).unwrap();
                fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
                assert_eq!(path.metadata().unwrap().modified().unwrap(), stamp);
            };
            overwrite(&changed);
            let next = capture();
            assert_eq!(original.model.path, next.model.path);
            assert_ne!(original.tag(), next.tag());
            assert_ne!(keys(), first);
            let isolated = Mutex::new(None::<Slot<()>>);
            assert!(prepared.model.bind_watched(&isolated, &pending, prepared.watch.as_ref(),
                || panic!("dispatched obsolete weights for {}", path.display())).is_err());
            assert!(original.model.admit(&warm).is_err());
            assert!(next.model.admit(&warm).is_err());
            assert!(original.verify(acpp::HIGGS, None, &original.tag()).is_err());
            overwrite(&bytes);
            assert_eq!(keys(), first);
            let restored = capture();
            restored.verify(acpp::HIGGS, None, &original.tag()).unwrap();
            assert!(restored.verify(acpp::HIGGS, None, &next.tag()).is_err());
            assert!(next.verify(acpp::HIGGS, None, &next.tag()).is_err());
            assert!(prepared.verify(acpp::HIGGS, None, &prepared.tag()).is_err());
            original.model.admit(&warm).unwrap();
        }
        fs::remove_file(dir.join("voice.GgUf")).unwrap();
        assert!(original.model.admit(&warm).is_err());
        let (tag, unavailable, attempt) = paths.higgs_test_keys();
        assert!(attempt.is_err());
        assert_eq!(tag, "higgs:!unavailable");
        assert!(!tag.contains(dir.to_str().unwrap()));
        assert_ne!(unavailable, first);
        assert!(crate::engines::for_window(root).iter().find(|e| e.id == "higgs").unwrap().unavailable.is_some());
        fs::write(root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(capture().tag(), "higgs:q6_k");
        assert_ne!(keys(), unavailable);
    }

    fn qwen_reference_decoded(source: &[u8]) -> Vec<f32> {
        source.iter().map(|byte| f32::from(*byte) / 255.0).collect()
    }

    fn qwen_reference_take(digest: Option<&str>) -> Synth {
        Synth {
            samples: Vec::new(),
            sr: 24_000,
            seed: 0,
            temperature: 1.0,
            defects: Vec::new(),
            seconds: 0.0,
            flawed: None,
            reference_digest: digest.map(str::to_owned),
        }
    }

    #[test]
    fn qwen_reference_digest_matches_the_decoded_source_bytes() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("ref.wav");
        let source = b"RIFF-source-passed-to-the-decoder".to_vec();
        fs::write(&wav, &source).unwrap();
        let expected_audio = qwen_reference_decoded(&source);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let captured = seen.clone();
        let cache = QwenReferenceCache::default();
        let actual = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            assert!(cache.try_lock().is_ok(), "the cache lock is held while decoding");
            *captured.lock().unwrap() = bytes.to_vec();
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();

        assert_eq!(seen.lock().unwrap().as_slice(), source.as_slice());
        assert_eq!(actual.audio.as_slice(), expected_audio.as_slice());
        assert_eq!(actual.digest, blake3::hash(&source).to_hex().to_string());
        assert_eq!(actual.digest.len(), 64);
    }

    #[test]
    fn qwen_reference_same_metadata_replacement_updates_the_next_attempt() {
        use std::fs::{self, OpenOptions};
        use std::time::{Duration, SystemTime};

        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("ref.wav");
        let first = b"first-reference";
        let second = b"other-reference";
        assert_eq!(first.len(), second.len());
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let set_mtime = |path: &Path| {
            OpenOptions::new().write(true).open(path).unwrap().set_modified(stamp).unwrap();
        };
        let cache = QwenReferenceCache::default();
        let calls = std::cell::Cell::new(0);

        fs::write(&wav, first).unwrap();
        set_mtime(&wav);
        let before = fs::metadata(&wav).unwrap();
        let one = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            calls.set(calls.get() + 1);
            assert_eq!(bytes, &first[..]);
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();

        fs::write(&wav, second).unwrap();
        set_mtime(&wav);
        let after = fs::metadata(&wav).unwrap();
        assert_eq!((before.len(), before.modified().unwrap()), (after.len(), after.modified().unwrap()));
        let two = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            calls.set(calls.get() + 1);
            assert_eq!(bytes, &second[..]);
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();

        assert_eq!(calls.get(), 2);
        assert_ne!(one.digest, two.digest);
        assert_eq!(one.digest, blake3::hash(first).to_hex().to_string());
        assert_eq!(two.digest, blake3::hash(second).to_hex().to_string());
        let expected_audio = qwen_reference_decoded(second);
        assert_eq!(two.audio.as_slice(), expected_audio.as_slice());
    }

    #[test]
    fn qwen_reference_reuses_unchanged_bytes_without_decoding_again() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("ref.wav");
        let source = vec![0x5au8; 96];
        fs::write(&wav, &source).unwrap();
        let cache = QwenReferenceCache::default();
        let calls = std::cell::Cell::new(0);
        let first = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            calls.set(calls.get() + 1);
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();

        fs::write(&wav, &source).unwrap();
        let second = qwen_reference_with(None, Some(&wav), &cache, |_| -> Result<Vec<f32>, String> {
            panic!("unchanged reference bytes were decoded twice")
        }).unwrap().unwrap();

        assert_eq!(calls.get(), 1);
        assert_eq!(first.digest, second.digest);
        assert!(Arc::ptr_eq(&first.audio, &second.audio));
    }

    #[test]
    fn qwen_reference_reports_read_and_decode_failures_without_stale_reuse() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let cache = QwenReferenceCache::default();
        let calls = std::cell::Cell::new(0);
        let missing = dir.path().join("missing.wav");
        let read_failure = qwen_reference_with(None, Some(&missing), &cache, |_| -> Result<Vec<f32>, String> {
            calls.set(calls.get() + 1);
            Ok(Vec::new())
        });
        assert!(read_failure.is_err());
        assert_eq!(calls.get(), 0);

        let wav = dir.path().join("ref.wav");
        fs::write(&wav, b"good").unwrap();
        let good = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            calls.set(calls.get() + 1);
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();
        assert_eq!(calls.get(), 1);

        fs::write(&wav, b"fail").unwrap();
        let decode_failure = qwen_reference_with(None, Some(&wav), &cache, |_| -> Result<Vec<f32>, String> {
            calls.set(calls.get() + 1);
            Err("decode failed".into())
        });
        assert_eq!(decode_failure.err().unwrap(), "decode failed");
        assert_eq!(calls.get(), 2);
        assert_ne!(good.digest, blake3::hash(b"fail").to_hex().to_string());

        let recovered = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            calls.set(calls.get() + 1);
            assert_eq!(bytes, &b"fail"[..]);
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();
        assert_eq!(calls.get(), 3);
        assert_eq!(recovered.digest, blake3::hash(b"fail").to_hex().to_string());

        fs::remove_file(&wav).unwrap();
        let gone = qwen_reference_with(None, Some(&wav), &cache, |_| -> Result<Vec<f32>, String> {
            panic!("decoder ran for an unavailable source")
        });
        assert!(gone.is_err());
    }

    #[test]
    fn qwen_reference_decodes_a_single_snapshot_when_the_path_is_replaced() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("ref.wav");
        let before = vec![b'a'; 256];
        let after = vec![b'b'; 256];
        fs::write(&wav, &before).unwrap();
        let cache = QwenReferenceCache::default();
        let first = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            assert_eq!(bytes, before.as_slice());
            fs::write(&wav, &after).unwrap();
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();

        assert_eq!(fs::read(&wav).unwrap().as_slice(), after.as_slice());
        let before_audio = qwen_reference_decoded(&before);
        assert_eq!(first.digest, blake3::hash(&before).to_hex().to_string());
        assert_eq!(first.audio.as_slice(), before_audio.as_slice());

        let second = qwen_reference_with(None, Some(&wav), &cache, |bytes| {
            assert_eq!(bytes, after.as_slice());
            Ok(qwen_reference_decoded(bytes))
        }).unwrap().unwrap();
        assert_eq!(second.digest, blake3::hash(&after).to_hex().to_string());
        let after_audio = qwen_reference_decoded(&after);
        assert_eq!(second.audio.as_slice(), after_audio.as_slice());
    }

    #[test]
    fn qwen_reference_decodes_a_real_wav_through_atomic_ffmpeg_output() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("sample.wav");
        crate::audio::wavio::write_mono_f32(&wav, &vec![0.2; 16000], 16000).unwrap();
        let audio = decode_qwen_reference(&std::fs::read(wav).unwrap()).unwrap();
        assert_eq!(audio.len(), crate::engines::qwen_tts::SAMPLE_RATE as usize);
        assert!(audio.iter().any(|s| s.abs() > 0.1));
    }

    #[test]
    fn qwen_reference_is_absent_for_a_preset_and_required_for_a_clone() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("ref.wav");
        fs::write(&wav, b"preset ignores a reference").unwrap();
        let cache = QwenReferenceCache::default();
        for reference in [Some(wav.as_path()), None] {
            assert!(qwen_reference(Some("ryan"), reference).unwrap().is_none());
            let selected = qwen_reference_with(Some("ryan"), reference, &cache, |_| -> Result<Vec<f32>, String> {
                panic!("a preset decoded a clone reference")
            }).unwrap();
            assert!(selected.is_none());
        }
        assert!(cache.lock().unwrap().as_ref().is_none());
        let missing = qwen_reference_with(None, None, &cache, |_| -> Result<Vec<f32>, String> {
            panic!("a clone decoded without a reference")
        });
        assert_eq!(qwen_reference(None, None).err().unwrap(), t!("speech-voice-preset-needed"));
        assert_eq!(missing.err().unwrap(), t!("speech-voice-preset-needed"));
    }

    #[test]
    fn qwen_reference_damaged_attempt_selection_keeps_its_digest() {
        let mut candidates = Candidates::default();
        for (kind, attempt, digest) in [
            ("runaway", 0, Some("first")),
            ("clipping", 1, Some("second")),
            ("clipping", 2, Some("third")),
            ("silence", 3, Some("fourth")),
            ("cutoff", 4, Some("fifth")),
        ] {
            candidates.consider(kind, attempt, qwen_reference_take(digest));
        }
        let (rank, attempt, take) = candidates.best.unwrap();
        assert_eq!((rank, attempt), (1, 1));
        assert_eq!(take.reference_digest.as_deref(), Some("second"));
    }

    #[test]
    fn higgs_snapshot_rejects_another_path_retirement_and_a_neighbouring_quant() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let select = |quant| {
            fs::write(root.join("active.json"), json!({"tts":quant,"tts_backend":"cpu"}).to_string()).unwrap();
        };
        for quant in ["q8_0", "q6_k"] {
            let dir = root.join(format!("higgs-{quant}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{quant}.gguf")), b"marker").unwrap();
        }
        select("q6_k");
        let capture = || RenderSnapshot::capture(root, acpp::HIGGS, None).map(|snapshot| snapshot.map(RenderSnapshot::into_versioned));
        let snapshot = capture().unwrap().unwrap();
        let pending = PendingUnloads::default();
        let host = Mutex::new(None);
        let warm = snapshot.model.bind(&host, &pending, || Ok(())).unwrap();
        snapshot.model.admit(&warm).unwrap();
        let mut wrong = snapshot.clone();
        wrong.model.path = root.join("elsewhere/q6_k.gguf");
        assert_eq!(wrong.tag(), snapshot.tag());
        assert!(wrong.model.admit(&warm).is_err());
        let published = std::cell::Cell::new(0);
        let publish = |choice: &VersionedSnapshot| -> Result<(), String> {
            choice.verify(acpp::HIGGS, None, &snapshot.tag())?;
            published.set(published.get() + 1);
            Ok(())
        };
        assert!(publish(&wrong).is_err());
        select("q8_0");
        assert!(publish(&snapshot).is_err());
        assert!(snapshot.model.admit(&warm).is_err());
        select("q6_k");
        fs::remove_file(&snapshot.model.path).unwrap();
        assert!(acpp::higgs_gguf(root).ends_with("q8_0.gguf"));
        assert!(capture().is_err());
        assert!(snapshot.model.bind(&host, &pending, || panic!("unexpected load")).is_err());
        assert!(publish(&snapshot).is_err());
        assert_eq!(published.get(), 0);
        fs::write(&snapshot.model.path, b"restored").unwrap();
        host.lock().unwrap().take();
        assert!(snapshot.model.admit(&warm).is_err());
    }

    #[test]
    fn guarded_retry_rewinds_only_this_operation_and_disconnects_late_callbacks() {
        let phrase = Arc::new(crate::speech::stream::Phrase::begin("host-retry", "host-suffix"));
        phrase.chunk(&[0.1; 4], 24_000);
        phrase.pause(2, 24_000);
        let prefix = phrase.mark();
        assert_eq!(prefix.from, 52);
        let gate = OperationGate::default();
        let guard = Guard { gate: None, ..test_guard(&gate) };
        let block = phrase.clone();
        let stale = guard.run(Some(phrase.clone()), || false, || {}, || {}, move |live| {
            let sink = live.unwrap();
            let retry = sink.retry_callback();
            for n in [5, 9] {
                sink.chunk(&[0.2; 3], 24_000);
                sink.chunk(&vec![0.3; n], 24_000);
                retry();
                assert_eq!(block.mark(), prefix);
            }
            sink.chunk(&[0.4; 6], 24_000);
            Ok(sink.clone())
        }).unwrap();
        let saved = phrase.mark();
        assert_eq!(saved.from, 58);
        stale.chunk(&[0.7], 24_000);
        stale.retry_callback()();
        assert_eq!(phrase.mark(), saved);
        for failure in [crate::jobs::CANCELLED, ENGINE_STUCK] {
            let error = guard.run::<()>(Some(phrase.clone()), || false, || {}, || {}, move |_| Err(failure.into()));
            assert_eq!(error.unwrap_err(), failure);
            assert_eq!(phrase.mark(), saved);
        }
        assert_eq!(guard.run(Some(phrase.clone()), || true, || {}, || {}, |_| -> Result<(), String> {
            panic!("cancelled between phrases")
        }).unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(phrase.mark(), saved);
    }

    fn test_guard(gate: &OperationGate) -> Guard<'_> {
        Guard {
            name: "Drama 3",
            operation: Operation::Block { phrase: 7, joined: false },
            gate: Some(gate),
            timeout: TEST_WAIT,
            grace: Duration::from_millis(20),
            poll: Duration::from_millis(1),
        }
    }

    pub(crate) fn simulate_stall(name: &'static str, operation: Operation, drama: bool) -> String {
        let gate = OperationGate::default();
        let guard = Guard {
            name, operation, gate: drama.then_some(&gate), timeout: Duration::ZERO,
            ..test_guard(&gate)
        };
        let phrase = Arc::new(crate::speech::stream::Phrase::begin("guard-test", "late"));
        let (release, wait) = mpsc::channel();
        let (started, ready) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let cancellation = OnceLock::new();
        let retired = std::cell::Cell::new(false);
        let error = guard.run(Some(phrase.clone()), || false, || {
            cancellation.get_or_init(|| ready.recv_timeout(TEST_WAIT).unwrap());
        }, || retired.set(true), move |sink| {
            started.send(()).unwrap();
            wait.recv_timeout(TEST_WAIT).unwrap();
            sink.unwrap().chunk(&[0.3; 480], 24_000);
            finished.send(()).unwrap();
            Ok(())
        }).unwrap_err();
        assert!(retired.get() && error.starts_with(ENGINE_STUCK), "{error}");
        let retry = Guard { timeout: TEST_WAIT, ..guard };
        if drama {
            assert!(gate.available().unwrap_err().starts_with(ENGINE_STUCK));
            assert!(gate.reserve("Drama 3", Operation::Load).unwrap_err().starts_with(ENGINE_STUCK));
            let blocked = retry.run::<()>(None, || false, || {}, || {}, |_| panic!("alias entered native code")).unwrap_err();
            assert!(blocked.starts_with(ENGINE_STUCK) && blocked.contains("synth phrase #7"), "{blocked}");
        }
        let independent = Guard { name: "Qwen3-TTS", gate: None, ..retry };
        assert_eq!(independent.run(None, || false, || {}, || {}, |_| Ok(42)), Ok(42));
        release.send(()).unwrap();
        done.recv_timeout(TEST_WAIT).unwrap();
        assert_eq!(phrase.first_ms(), None);
        let deadline = Instant::now() + TEST_WAIT;
        while gate.available().is_err() {
            assert!(Instant::now() < deadline, "late completion did not release Drama");
            std::thread::yield_now();
        }
        assert_eq!(retry.run(None, || false, || {}, || {}, |_| Ok(17)), Ok(17));
        error
    }

    #[test]
    fn stuck_drama_blocks_load_and_alias_until_native_exit_but_not_another_engine() {
        let error = simulate_stall("Drama 3", Operation::Block { phrase: 7, joined: false }, true);
        assert!(error.contains("synth phrase #7"), "{error}");
    }

    #[test]
    fn completion_during_retirement_cannot_expose_a_new_call_to_old_cleanup() {
        let gate = OperationGate::default();
        let guard = Guard { timeout: Duration::ZERO, ..test_guard(&gate) };
        let (release, wait) = mpsc::channel();
        let result = guard.run(None, || false, || {}, || {
            release.send(()).unwrap();
            let deadline = Instant::now() + TEST_WAIT;
            while gate.0.lock().unwrap().strong_count() > 1 {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert!(gate.reserve("Drama 3", Operation::Synth).is_err(), "old watchdog still retiring");
        }, move |_| {
            wait.recv_timeout(TEST_WAIT).unwrap();
            Ok(())
        });
        assert!(result.unwrap_err().starts_with(ENGINE_STUCK));
        let next = gate.reserve("Drama 3", Operation::Block { phrase: 8, joined: false }).unwrap();
        assert!(gate.reserve("Drama 3", Operation::Synth).unwrap_err().contains("phrase #8"));
        drop(next);
        assert!(gate.available().is_ok());
    }

    #[test]
    fn timeout_user_stop_panic_and_native_error_are_distinct_and_release_drama() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let gate = OperationGate::default();
        for user_stop in [false, true] {
            let guard = Guard {
                timeout: if user_stop { TEST_WAIT } else { Duration::ZERO },
                grace: TEST_WAIT, ..test_guard(&gate)
            };
            let stop = Arc::new(AtomicBool::new(false));
            let request = stop.clone();
            let (release, wait) = mpsc::channel();
            let sent = OnceLock::new();
            let error = guard.run(None, || stop.load(Ordering::Acquire), || {
                sent.get_or_init(|| release.send(()).unwrap());
            }, || panic!("cooperative stop retired the engine"), move |_| {
                request.store(user_stop, Ordering::Release);
                wait.recv_timeout(TEST_WAIT).unwrap();
                Ok(())
            }).unwrap_err();
            if user_stop {
                assert_eq!(error, crate::jobs::CANCELLED);
            } else {
                assert!(error.contains("synth phrase #7") && !error.starts_with(ENGINE_STUCK), "{error}");
            }
        }
        let guard = test_guard(&gate);
        let panic = guard.run::<()>(None, || false, || {}, || {}, |_| panic!("native panic")).unwrap_err();
        assert!(panic.contains(&t!("render-synth-thread-ended")) && panic.contains("phrase #7"));
        let failed = guard.run::<()>(None, || false, || {}, || {}, |_| Err("native failure".into()));
        assert_eq!(failed.unwrap_err(), "native failure");
        assert_eq!(guard.run(None, || false, || {}, || {}, |_| Ok(12)), Ok(12));
    }

    #[test]
    fn only_drama_gets_one_style_prefix_and_both_native_paths_clean_the_raw_phrase() {
        let line = "— «Здравствуйте!» (2020) [laughs] (его слова).";
        let direction = "[тихо.]\r\n (с грустью) ] Ещё… 稍慢。";
        assert_eq!(native_text(line.into(), Some(direction), false), line, "Qwen keeps text and instruct separate");
        for empty in [None, Some(""), Some(" \n [.] !? - ")] {
            assert_eq!(native_text(line.into(), empty, true), line);
        }
        let text = native_text(line.into(), Some(direction), true);
        let sr = 24_000;
        let body = speech(1.0, sr);
        let mut raw = vec![0.0; sr as usize * 3];
        raw.extend_from_slice(&body);
        let sink = LiveSink(Mutex::new(None));
        for streaming in [false, true] {
            for joined in [false, true] {
                let expected = if joined { crate::audio::trim::trim_edges(&raw, sr as u32).0 } else { raw[sr as usize * 3 - 1440..].to_vec() };
                let synth = |input: &str| {
                    assert_eq!(input, format!("[тихо с грустью Ещё 稍慢] {line}"));
                    Ok(raw.clone())
                };
                let (samples, rate) = drama_phrase(&text, sr as u32, joined, streaming.then_some(&sink),
                    |input| { assert!(!streaming); synth(input) },
                    |input, _| { assert!(streaming); synth(input) },
                ).unwrap();
                assert_eq!(rate, sr);
                assert_eq!(samples, expected);
            }
        }
    }

    #[test]
    fn eviction_waits_for_the_last_owner_and_its_unload_then_reuses_the_replacement() {
        struct FakeVoice {
            unload: Option<(Arc<UnloadPool>, mpsc::Sender<Unloading>)>,
        }
        impl Drop for FakeVoice {
            fn drop(&mut self) {
                if let Some((pool, started)) = &self.unload {
                    assert!(!pool.is_idle(), "retirement must cover the last Drop");
                    started.send(pool.register()).unwrap();
                }
            }
        }

        let host = Arc::new(Mutex::new(None));
        let pending = Arc::new(PendingUnloads::default());
        let (started, unloading) = mpsc::channel();
        let old = load_or_reuse(&host, HostKey::Other("old".into()), Backend::Vulkan, &pending, || Ok(()), || {
            Ok(FakeVoice { unload: Some((pending.pool(Backend::Vulkan).clone(), started)) })
        }).unwrap();
        let deadline = Duration::from_secs(5);
        let (loaded, loads) = mpsc::channel();
        let (done, results) = mpsc::channel();
        for _ in 0..2 {
            let host = host.clone();
            let pending = pending.clone();
            let loaded = loaded.clone();
            let done = done.clone();
            let previous = Arc::downgrade(&old);
            let (ready, waiting) = mpsc::channel();
            std::thread::spawn(move || {
                let start = Instant::now();
                let entered = OnceLock::new();
                let next = load_or_reuse(&host, HostKey::Other("next".into()), Backend::Cuda, &pending, || {
                    assert!(start.elapsed() < deadline);
                    if previous.upgrade().is_some_and(|voice| voice.retired.get().is_some()) {
                        entered.get_or_init(|| ready.send(()).unwrap());
                    }
                    Ok(())
                }, || {
                    loaded.send(()).unwrap();
                    Ok(FakeVoice { unload: None })
                }).unwrap();
                done.send(next).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
        }
        let pause = Duration::from_millis(150);
        assert_eq!(loads.recv_timeout(pause), Err(mpsc::RecvTimeoutError::Timeout));
        drop(old);
        let release = unloading.recv_timeout(deadline).unwrap();
        assert_eq!(loads.recv_timeout(pause), Err(mpsc::RecvTimeoutError::Timeout));
        drop(release);
        let first = results.recv_timeout(deadline).unwrap();
        let second = results.recv_timeout(deadline).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(loads.try_iter().count(), 1);
    }

    #[test]
    fn cancelled_loader_leaves_the_unload_pending_and_the_other_device_can_load() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let deadline = Duration::from_secs(5);
        for (busy, free) in [(Backend::Cpu, Backend::Cuda), (Backend::Vulkan, Backend::Cpu)] {
            let host = Arc::new(Mutex::new(None));
            let pending = Arc::new(PendingUnloads::default());
            let unload = pending.pool(busy).register();
            let stop = Arc::new(AtomicBool::new(false));
            let (ready, waiting) = mpsc::channel();
            let (done, result) = mpsc::channel();
            {
                let host = host.clone();
                let pending = pending.clone();
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let start = Instant::now();
                    let attempted = load_or_reuse(&host, HostKey::Other("blocked".into()), busy, &pending, || {
                        assert!(start.elapsed() < deadline);
                        ready.send(()).unwrap();
                        if stop.load(Ordering::SeqCst) {
                            return Err(crate::jobs::CANCELLED.into());
                        }
                        Ok(())
                    }, || panic!("loaded before unload or after cancellation"));
                    done.send(attempted.err()).unwrap();
                });
            }
            // Only a waiter polling for cancellation keeps checking without making a load.
            for _ in 0..4 {
                waiting.recv_timeout(deadline).unwrap();
            }
            let (loaded, independent) = mpsc::channel();
            {
                let host = host.clone();
                let pending = pending.clone();
                std::thread::spawn(move || {
                    let next = load_or_reuse(&host, HostKey::Other("free".into()), free, &pending, || Ok(()), || Ok(42)).unwrap();
                    loaded.send(next).unwrap();
                });
            }
            let next = independent.recv_timeout(deadline).unwrap();
            assert_eq!(next.engine, 42);
            stop.store(true, Ordering::SeqCst);
            assert_eq!(result.recv_timeout(deadline).unwrap().as_deref(), Some(crate::jobs::CANCELLED));
            assert!(!pending.pool(busy).is_idle());
            drop(unload);
            assert!(pending.pool(busy).is_idle());
            let warm = load_or_reuse(&host, HostKey::Other("free".into()), free, &pending, || Ok(()), || panic!("loaded twice")).unwrap();
            assert!(Arc::ptr_eq(&warm, &next));
        }
    }

    /// A project render passes its phrase as the stream consumer, but that is no live player: the Higgs retry after a
    /// dropped stream must stay on for it. Only a block an agent says aloud is heard as it comes.
    #[test]
    fn a_project_render_s_phrase_is_not_played_aloud() {
        assert!(!played_aloud(&None), "nothing hears it");
        let phrase = Some(Arc::new(crate::speech::stream::Phrase::begin("fix56: a project only rendered", "block")));
        assert!(!played_aloud(&phrase), "the render's own consumer is not the live player");
    }

    fn speech(secs: f64, sr: i32) -> Vec<f32> {
        let n = (secs * sr as f64) as usize;
        (0..n).map(|i| if (i / (sr as usize / 5)) % 2 == 0 { 0.3 * ((i as f32) * 0.05).sin() } else { 0.0 }).collect()
    }

    #[test]
    fn a_runaway_a_cut_off_and_silence_are_defects_and_speech_is_not() {
        let sr = 24_000;
        assert_eq!(defect(&speech(30.0, sr), sr, 10, "ru", 1.0, 0.0), Some("runaway"));
        assert_eq!(defect(&speech(4.8, sr), sr, 10, "ru", 1.0, 0.0), None, "0.2 s a char + 3 s is still speech");
        assert_eq!(defect(&speech(5.5, sr), sr, 10, "ru", 1.0, 0.0), Some("runaway"));
        assert_eq!(defect(&speech(0.2, sr), sr, 40, "ru", 1.0, 0.0), Some("cutoff"));
        assert_eq!(defect(&vec![0.001; sr as usize * 2], sr, 20, "ru", 1.0, 0.0), Some("silence"));
        assert_eq!(defect(&speech(2.0, sr), sr, 25, "ru", 1.0, 0.0), None);
    }

    #[test]
    fn a_written_pause_is_no_runaway_and_no_cutoff_of_the_model() {
        let sr = 24_000;
        // «Спокойной ночи.» and a written [pause 5s]: the words take 1.4 s, the take 6.4 s
        let mut take = speech(1.4, sr);
        take.extend(std::iter::repeat_n(0.0, sr as usize * 5));
        assert_eq!(defect(&take, sr, 16, "ru", 1.0, 0.0), Some("runaway"), "without the written pause the take is too long");
        assert_eq!(defect(&take, sr, 16, "ru", 1.0, 5.0), None, "the written pause explains the length, so the words are judged alone");
        // 60 characters need at least 2.7 s: the 6.4 s file hides it, the 1.4 s of words do not
        assert_eq!(defect(&take, sr, 60, "ru", 1.0, 0.0), None, "without the pause the file is long enough");
        assert_eq!(defect(&take, sr, 60, "ru", 1.0, 5.0), Some("cutoff"), "the written pause leaves 1.4 s for 60 characters");
    }

    /// A Chinese phrase in a project of language «auto» is paced as Chinese: 40 ideographs read in 9 s were a «runaway»
    /// by the Russian rate on every attempt.
    #[test]
    fn a_phrase_of_auto_language_is_paced_by_its_script() {
        let sr = 24_000;
        let zh = "今天晚上八点我们在老桥旁边见面然后一起去看电影吃饭聊天散步回家休息明天再见朋友们";
        let chars = zh.chars().filter(|c| c.is_alphanumeric()).count();
        assert_eq!(pace_lang(zh, "auto"), "zh");
        assert_eq!(pace_lang(zh, ""), "zh");
        assert_eq!(pace_lang("今日はいい天気ですね", "auto"), "ja");
        assert_eq!(pace_lang("오늘 날씨가 좋네요", "auto"), "ko");
        assert_eq!(pace_lang("Сегодня в восемь вечера", "auto"), "ru");
        assert_eq!(pace_lang(zh, "en"), "en", "a language set by hand stands");
        assert_eq!(defect(&speech(9.0, sr), sr, chars, pace_lang(zh, "auto"), 1.0, 0.0), None);
        assert_eq!(defect(&speech(12.0, sr), sr, chars, pace_lang(zh, "auto"), 1.0, 0.0), None);
        assert_eq!(defect(&speech(12.0, sr), sr, chars, "ru", 1.0, 0.0), Some("runaway"));
        assert!(expected_secs(zh, "auto") > 6.0);
    }

    #[test]
    fn a_chinese_line_is_given_the_time_its_syllables_take() {
        let sr = 24_000;
        let line = "床前明月光，疑是地上霜。举头望明月，低头思故乡。";
        let chars = line.chars().filter(|c| c.is_alphanumeric()).count();
        assert_eq!(defect(&speech(8.0, sr), sr, chars, "zh", 1.0, 0.0), None, "20 syllables in 8 s is a calm reading");
        assert_eq!(defect(&speech(8.0, sr), sr, chars, "ru", 1.0, 0.0), Some("runaway"), "20 Russian letters in 8 s are not");
        assert_eq!(defect(&speech(30.0, sr), sr, chars, "zh", 1.0, 0.0), Some("runaway"));
    }

    #[test]
    fn numbers_are_measured_by_how_they_are_said() {
        let sr = 24_000;
        let raw = "Встреча 12.03 в 18:30, билет стоит 150 руб., а на улице −5 °C.";
        let opts = crate::text::prep::Opts { lang: "ru", voice: None, engine: "higgs", entries: &[], normalize: true, normalize_off: &[] };
        let spoken = crate::text::prep::prepare(raw, &opts).prepared.text;
        let count = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).count();
        let take = speech(count(raw) as f64 * RUNAWAY_PER_CHAR + RUNAWAY_SLACK + 1.0, sr);
        assert_eq!(defect(&take, sr, count(raw), "ru", 1.0, 0.0), Some("runaway"), "the written digits are too short a yardstick");
        assert_eq!(defect(&take, sr, count(&spoken), "ru", 1.0, 0.0), None, "{spoken}");
    }

    #[test]
    fn a_clipped_take_is_a_defect() {
        let sr = 24_000;
        let mut loud = speech(2.0, sr);
        for v in loud.iter_mut().step_by(50) {
            *v = 1.0;
        }
        assert_eq!(defect(&loud, sr, 25, "ru", 1.0, 0.0), Some("clipping"));
        let mut touched = speech(2.0, sr);
        touched[100..110].iter_mut().for_each(|v| *v = 1.0);
        assert_eq!(defect(&touched, sr, 25, "ru", 1.0, 0.0), None, "a few samples at full scale are not heard");
    }

    #[test]
    fn tail_click_measures_the_resampled_step_and_ratio_only_in_the_last_30_ms() {
        let sr = 48_000;
        let len = sr / 2;
        let mut take: Vec<f32> = (0..len)
            .map(|i| (0.06 * (std::f64::consts::TAU * 200.0 * i as f64 / sr as f64).sin()) as f32)
            .collect();
        // At 24 kHz the tone steps by at most 0.00314 and its RMS is 0.06 / sqrt(2).
        let (ratio, jump) = tail_click(&take, sr);
        assert!((0.05..0.14).contains(&ratio), "clean ratio {ratio}");
        assert!((0.002..0.006).contains(&jump), "clean step {jump}");

        let mut earlier = take.clone();
        earlier[len - sr * 40 / 1000 - 1] = 0.9;
        let (early_ratio, early_jump) = tail_click(&earlier, sr);
        assert!((0.05..0.14).contains(&early_ratio), "early ratio {early_ratio}");
        assert!((0.002..0.006).contains(&early_jump), "early step {early_jump}");

        // Halving the bandwidth roughly halves an isolated impulse aligned to an output frame.
        take[len - sr / 100 - 1] = 0.9;
        let (click_ratio, click_jump) = tail_click(&take, sr);
        assert!((7.0..12.0).contains(&click_ratio) && click_ratio > CLICK_RATIO, "click ratio {click_ratio}");
        assert!((0.3..0.5).contains(&click_jump), "click step {click_jump}");

        let window = sr * 230 / 1000 + 1;
        assert_eq!(tail_click(&take[len - window + 1..], sr), (0.0, 0.0));
        let (at_ratio, at_jump) = tail_click(&take[len - window..], sr);
        assert!((at_ratio - click_ratio).abs() < 0.001 && (at_jump - click_jump).abs() < 0.0001);
    }

    /// A click at the end of a take is faded out and the take is kept, at any sample rate; a take that ends clean is
    /// left as the engine gave it.
    #[test]
    fn a_click_at_the_end_is_faded_out_and_the_take_kept() {
        for sr in [24_000, 44_100, 48_000] {
            let mut take = speech(2.0, sr);
            let n = take.len();
            for v in &mut take[n - sr as usize / 4..] {
                *v = 0.01 * *v;
            }
            let clean = take.clone();
            for v in &mut take[n - sr as usize / 100..n - sr as usize / 200] {
                *v = 0.6;
            }
            assert!(tail_click(&take, sr as usize).0 > CLICK_RATIO, "{sr} Hz");
            assert!(soften_tail_click(&mut take, sr as usize), "{sr} Hz");
            assert!(tail_click(&take, sr as usize).1 < 0.3, "the step is taken down with the fade, {sr} Hz");
            assert_eq!(take[n - 1], 0.0);
            assert_eq!(take[..n - sr as usize * 30 / 1000], clean[..n - sr as usize * 30 / 1000], "the speech before the last 30 ms is untouched");
            assert_eq!(defect(&take, sr, 25, "ru", 1.0, 0.0), None);
            let mut untouched = clean.clone();
            assert!(!soften_tail_click(&mut untouched, sr as usize));
            assert_eq!(untouched, clean);
        }
    }

    /// Speech asked faster is shorter and asked slower is longer: the limits follow the asked pace.
    #[test]
    fn the_asked_pace_moves_the_limits() {
        let sr = 24_000;
        assert_eq!(defect(&speech(1.5, sr), sr, 40, "ru", 1.0, 0.0), Some("cutoff"));
        assert_eq!(defect(&speech(1.5, sr), sr, 40, "ru", 0.5, 0.0), None, "twice as fast: 40 chars in 1.5 s is the asked pace");
        assert_eq!(defect(&speech(14.0, sr), sr, 40, "ru", 1.0, 0.0), Some("runaway"));
        assert_eq!(defect(&speech(14.0, sr), sr, 40, "ru", 2.0, 0.0), None, "twice as slow");
        assert_eq!(pace_of(crate::engines::supertonic::DEFAULT_SPEED), 1.0);
    }

    #[test]
    fn a_steady_hum_is_a_defect() {
        let sr = 24_000;
        let hum: Vec<f32> = (0..sr as usize * 3).map(|i| 0.2 * ((i as f32) * 0.03).sin()).collect();
        assert_eq!(defect(&hum, sr, 30, "ru", 1.0, 0.0), Some("hum"));
    }

    #[test]
    fn the_token_cap_follows_the_expected_length() {
        assert_eq!(token_cap(10, "ru"), ((10.0 * RUNAWAY_PER_CHAR + RUNAWAY_SLACK + 1.0) * FRAMES_PER_SEC).ceil() as u32 + 8, "frames of 40 ms to a second past the runaway");
        assert_eq!(token_cap(2_000, "ru"), 2048);
        assert!(token_cap(40, "zh") > token_cap(40, "ru"), "an ideograph is a syllable");
        let short = expected_secs("Да.", "ru");
        let long = expected_secs(&"слово ".repeat(40), "ru");
        assert!(short < 1.0 && long > 15.0);
    }

    /// A phrase waits for its engine as long as that engine takes on this machine: 45 s for a short one at first, three
    /// times its pace once it is known, and half as long again as a phrase that ran out of time.
    #[test]
    fn the_wait_for_a_phrase_follows_the_engine_s_pace_here() {
        let engine = "test engine of the pace";
        assert_eq!(guard_timeout(engine, 2.0), Duration::from_secs(45));
        assert_eq!(guard_timeout(engine, 10.0), Duration::from_secs(80), "eight times a long phrase");
        note_pace(engine, 2.0, Duration::from_secs(40), true);
        assert_eq!(guard_timeout(engine, 2.0), Duration::from_secs(120), "a slow card: 20 s of work a second, three times that");
        let hung = "test engine that ran out of time";
        note_pace(hung, 1.0, Duration::from_secs(45), false);
        assert_eq!(guard_timeout(hung, 1.0), Duration::from_secs_f64(202.5), "the next phrase waits half as long again, thrice");
        assert_eq!(guard_timeout("test engine on a fast card", 600.0), Duration::from_secs(1800), "half an hour at most");
    }

    #[test]
    fn out_of_range_parameters_are_refused() {
        assert!(Params::default().checked().is_ok());
        assert!(Params { temperature: 5.0, ..Default::default() }.checked().is_err());
        assert!(Params { seed_mode: "sometimes".into(), ..Default::default() }.checked().is_err());
    }


    #[test]
    fn a_chosen_engine_brings_its_sampling_defaults() {
        // the engines' own recommended sampling, verified against our forks: Drama 3 (drama-rs), Higgs v3
        // (audio.cpp model_specs/higgs_audio_tts.json), Qwen3-TTS (qwentts.cpp).
        let mut p = Params::default();
        p.engine_defaults(&crate::engines::drama());
        assert_eq!((p.temperature, p.top_k, p.top_p), (1.0, 30, 0.9));
        p.engine_defaults(&crate::engines::higgs());
        assert_eq!((p.temperature, p.top_k, p.top_p), (0.8, 30, 0.8));
        p.engine_defaults(&crate::engines::qwen());
        assert_eq!((p.temperature, p.top_k, p.top_p), (0.9, 50, 1.0));
    }

    #[test]
    fn the_setting_keeps_the_voicing_model_when_it_is_asked() {
        let root = tempfile::tempdir().unwrap();
        assert!(!keep_loaded(root.path()), "the voicing model gives its room away by default");
        std::fs::write(root.path().join("active.json"), r#"{"tts_keep_loaded":"1"}"#).unwrap();
        assert!(keep_loaded(root.path()), "the setting keeps it");
        std::fs::write(root.path().join("active.json"), r#"{"tts_keep_loaded":"0"}"#).unwrap();
        assert!(!keep_loaded(root.path()), "turned off, it gives the room again");
    }

    #[test]
    fn voxcpm_host_checks_the_model_and_key_then_reaches_the_real_loader() {
        let models = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let path = speech_engines::voxcpm::gguf(models.path());
        assert_eq!(
            super::voxcpm(repo.path(), models.path(), "not-yet-captured").err().expect("missing VoxCPM2 must fail"),
            t!("render-voxcpm-model-missing", path = path.display().to_string())
        );

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"GGUFmodel").unwrap();
        let source = crate::engines::voxcpm::current_source(models.path()).unwrap();
        assert_eq!(
            super::voxcpm(repo.path(), models.path(), "wrong-key").err().expect("wrong key must fail"),
            crate::engines::voxcpm::load_failed(format!("VoxCPM2: expected model key does not match {}", path.display()))
        );

        std::fs::write(models.path().join("active.json"), r#"{"tts_backend":"cpu"}"#).unwrap();
        let exe = crate::engines::acpp::exe(repo.path(), Build::for_this_mac().unwrap_or(Build::Cpu));
        assert_eq!(
            super::voxcpm(repo.path(), models.path(), &source.key).err().expect("missing server must fail"),
            crate::engines::voxcpm::load_failed(t!("acpp-no-server", path = exe.display().to_string()))
        );

        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            super::voxcpm(repo.path(), models.path(), &source.key).err().expect("removed GGUF must fail"),
            t!("render-voxcpm-model-missing", path = path.display().to_string())
        );
    }

    #[test]
    fn voxcpm_warm_host_reuses_the_same_content_key_and_reloads_a_changed_key() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let host = Mutex::new(None);
        let pending = PendingUnloads::default();
        let path = Path::new("models/voxcpm2/voxcpm2-q8_0.gguf");
        let one = super::voxcpm_cache_key(Build::Cpu, path, "voxcpm2-v1-one");
        let same = super::voxcpm_cache_key(Build::Cpu, path, "voxcpm2-v1-one");
        let two = super::voxcpm_cache_key(Build::Cpu, path, "voxcpm2-v1-two");
        let other_device = super::voxcpm_cache_key(Build::Vulkan, path, "voxcpm2-v1-one");
        assert_eq!(one, same);
        assert_ne!(one, two);
        assert_ne!(one, other_device);

        let loads = AtomicUsize::new(0);
        let first = load_or_reuse(&host, HostKey::Other(one), Backend::Cpu, &pending, || Ok(()), || {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok(1)
        })
        .unwrap();
        let reused = load_or_reuse(&host, HostKey::Other(same), Backend::Cpu, &pending, || Ok(()), || {
            panic!("the warm VoxCPM2 client was loaded twice for the same content key")
        })
        .unwrap();
        assert!(Arc::ptr_eq(&first, &reused));
        assert_eq!(loads.load(Ordering::SeqCst), 1);

        drop(reused);
        drop(first);
        let reloaded = load_or_reuse(&host, HostKey::Other(two), Backend::Cpu, &pending, || Ok(()), || {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok(2)
        })
        .unwrap();
        assert_eq!(reloaded.engine, 2);
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn voxcpm_host_sends_only_the_allowed_request_options() {
        let no_cap = crate::engines::voxcpm::speak_options(99, 0);
        assert_eq!(
            no_cap,
            json!({
                "seed": 99,
                "num_inference_steps": 10,
                "guidance_scale": 2.0,
                "retry_badcase": true,
            })
            .as_object()
            .unwrap()
            .clone()
        );
        let capped = crate::engines::voxcpm::speak_options(99, 256);
        assert_eq!(capped["max_tokens"], json!(256));
        assert!(!capped.contains_key("temperature"));
        assert!(!capped.contains_key("top_k"));
        assert!(!capped.contains_key("top_p"));
        assert!(!capped.contains_key("allow_incomplete_generation"));
    }
}
