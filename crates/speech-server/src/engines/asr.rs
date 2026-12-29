//! ASR launch specifications and construction. Settings and preparation belong to the caller.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard};

use dub_asr::acpp::Language;

use crate::engines::acpp;
use crate::app::component_sessions::JobSnapshot;
use crate::engines::tcpp_asr;

/// Выбор ASR-движка для одной джобы: модель transcribe.cpp (Parakeet, Nemotron) либо Whisper (бинарь + модель + квант + девайс).
#[derive(Debug, Clone)]
pub enum AsrChoice {
    /// A GGUF model run by transcribe.cpp on the GPU.
    Ggml { models_root: PathBuf, build: crate::engines::tcpp_asr::Build, model: &'static crate::engines::tcpp_asr::Model },
    /// CrisperWhisper 2.0 turbo in the studio's audiocpp_server on the build of the recognition device (`choice`, see
    /// `acpp::build_for`); the language of «auto» is heard by VoxLingua107 on the transcribe.cpp build of that device.
    CrisperWhisper { repo_root: PathBuf, models_root: PathBuf, choice: &'static str, build: crate::engines::tcpp_asr::Build },
    /// A model of transcribe.cpp's catalogue (Parakeet TDT v3, Nemotron 3.5) run by the studio's audiocpp_server on the build of the
    /// recognition device, reading the same GGUF; Live streams it through transcribe.cpp's `build`.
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
    pub(crate) fn for_profile(repo: &Path, root: &Path, selection: &super::profiles::ProfileSelection, lang: &str)
        -> Result<Self, String>
    {
        let row = selection.checked(None)?;
        if row["task"] != "asr" || row["mode"] != serde_json::json!(acpp_server::Mode::Offline) {
            return Err("unsupported_mode".into());
        }
        let id = row["model"].as_str().ok_or("model_missing")?;
        let choice = super::models::server_choice(root, "asr_backend");
        let build = super::models::tcpp_build(root);
        let spec = if id == acpp::CRISPERWHISPER {
            Self::CrisperWhisper { repo_root:repo.into(), models_root:root.into(), choice, build }
        } else {
            let model = tcpp_asr::model(id).ok_or("unsupported_model")?;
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

/// A transcribe.cpp recogniser that unloads the process's model when its holder lets it go: a Listening job or a take
/// check at its end, Live when it is switched off (it holds one recogniser for the whole conversation).
struct Unloading(dub_asr::tcpp::TcppEngine, JobSnapshot);

impl Drop for Unloading {
    fn drop(&mut self) {
        dub_asr::tcpp::unload();
    }
}

impl dub_asr::AsrEngine for Unloading {
    fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<dub_asr::Segment>, dub_asr::AsrError> {
        self.0.transcribe(wav, lang)
    }
    fn transcribe_turns(&mut self, wav: &Path, turns: &[dub_asr::Turn], lang: &str) -> Result<Vec<dub_asr::SpeakerSegment>, dub_asr::AsrError> {
        self.0.transcribe_turns(wav, turns, lang)
    }
    fn transcribe_many(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<String, dub_asr::AsrError>> {
        self.0.transcribe_many(files, lang)
    }
    fn transcribe_many_words(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<Vec<dub_asr::Word>, dub_asr::AsrError>> {
        self.0.transcribe_many_words(files, lang)
    }
}

struct WhisperInputs {
    engine_dir: PathBuf,
    langid: PathBuf,
    prompt: Option<String>,
}

/// A recogniser in the server of a job: its weights leave the card when the job lets it go, the server stays.
struct ServerUnloading {
    repo_root: PathBuf,
    models_root: PathBuf,
    build: acpp_server::asset::Build,
    id: &'static str,
    snapshot: JobSnapshot,
    whisper: Option<WhisperInputs>,
    last: Option<Arc<acpp_server::Server>>,
    /// The stop flag of the Live conversation this recogniser hears, when it hears one.
    stop: Option<Arc<LiveStop>>,
}

impl Drop for ServerUnloading {
    fn drop(&mut self) {
        let Some(server) = self.last.take() else { return };
        if self.stop.is_some() {
            // Stop and switch join the listener. Even before stop, an error drops this Live file recogniser
            // before the phrase stream that may still own the same gate.
            acpp::defer_unload_one(server, self.id);
            return;
        }
        let backend = server.config().backend;
        unload_batch(acpp::backend_key(backend), &server, || acpp_server::SERVERS.running(backend), |server| {
            if let Err(e) = server.unload(&[self.id]) {
                tracing::error!("[ERROR] audiocpp_server {} did not unload {}: {e}", server.pid(), self.id);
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
        if cancelled() {
            return Err(dub_asr::AsrError::Parakeet(crate::jobs::CANCELLED.to_string()));
        }
        *last = Some(server.clone());
        match request(server) {
            Err(e) if !retried && dropped(&e) && !cancelled() => {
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
        _ => Ok((Language::Own, None)),
    }
}

impl ServerUnloading {
    fn recognize<T>(
        &mut self, mut request: impl FnMut(&mut dub_asr::acpp::AcppAsr) -> Result<T, dub_asr::AsrError>,
    ) -> Result<T, dub_asr::AsrError> {
        server_recognition(
            acpp::backend_key(self.build.backend()), self.stop.as_deref(), &mut self.last,
            |held| acpp::open_pinned(&self.repo_root, &self.models_root, self.build, self.id, held, &self.snapshot),
            |server| {
                let (language, prompt) = recognition_options(self.id, self.whisper.as_ref())?;
                let mut engine = dub_asr::acpp::AcppAsr::new(server, self.id, language).with_prompt(prompt);
                request(&mut engine)
            },
        )
    }
}

impl dub_asr::AsrEngine for ServerUnloading {
    fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<dub_asr::Segment>, dub_asr::AsrError> {
        self.recognize(|engine| engine.transcribe(wav, lang))
    }
    fn transcribe_turns(&mut self, wav: &Path, turns: &[dub_asr::Turn], lang: &str) -> Result<Vec<dub_asr::SpeakerSegment>, dub_asr::AsrError> {
        self.recognize(|engine| engine.transcribe_turns(wav, turns, lang))
    }
    /// The server takes one request at a time: the batch is asked file by file instead of all beside itself, whose
    /// parallel requests made the server drop every one but the first.
    fn transcribe_many(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<String, dub_asr::AsrError>> {
        files.iter().map(|f| self.transcribe(f, lang).map(|segs| dub_asr::join_text(segs.iter().map(|s| s.text.as_str())))).collect()
    }
    fn transcribe_many_words(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<Vec<dub_asr::Word>, dub_asr::AsrError>> {
        files.iter().map(|f| self.transcribe(f, lang).map(|segs| segs.into_iter().flat_map(|s| s.words).collect())).collect()
    }
}

/// Whether the error is the connection to the server, not what it heard.
fn dropped(e: &dub_asr::AsrError) -> bool {
    let told = e.to_string();
    told.contains("error sending request") || told.contains("request or response body error") || told.contains("connection")
}

pub fn build_engine(choice: &AsrChoice, prompt: Option<String>) -> Result<Box<dyn dub_asr::AsrEngine>, String> {
    build(choice, prompt, None)
}

/// The Live conversation's recogniser: `stop` is the conversation's stop flag, so a recogniser let go on Stop recording
/// or on a change of the recogniser does not wait for the gate another stage may hold (see `ServerUnloading::drop`).
pub fn build_engine_live(choice: &AsrChoice, stop: Arc<LiveStop>) -> Result<Box<dyn dub_asr::AsrEngine>, String> {
    build(choice, None, Some(stop))
}

fn build(choice: &AsrChoice, prompt: Option<String>, stop: Option<Arc<LiveStop>>) -> Result<Box<dyn dub_asr::AsrEngine>, String> {
    tracing::info!("recognition: {} [{}]", choice.label(), choice.describe());
    let repo = match choice {
        AsrChoice::Ggml { models_root, .. } => models_root.parent().ok_or("transcribe: missing studio root")?,
        AsrChoice::CrisperWhisper { repo_root, .. } | AsrChoice::Server { repo_root, .. } => repo_root.as_path(),
    };
    let snapshot = acpp::audio_snapshot(repo)?;
    let engine: Box<dyn dub_asr::AsrEngine> = match choice {
        AsrChoice::Ggml { models_root, build, model } => {
            let root = tcpp_asr::common_root(&snapshot, models_root, *build, Some(model))?;
            Box::new(Unloading(dub_asr::tcpp::TcppEngine::new(&root, *build, model), snapshot.clone()))
        }
        AsrChoice::CrisperWhisper { repo_root, models_root, choice: device, build: language_build }
        | AsrChoice::Server { repo_root, models_root, choice: device, build: language_build, .. } => {
            let id = if let AsrChoice::Server { model, .. } = choice {
                model.id
            } else {
                acpp::CRISPERWHISPER
            };
            let build = acpp::build_for(device)?;
            let whisper = if id == acpp::CRISPERWHISPER {
                let (engine_dir, langid) = tcpp_asr::inputs(&snapshot, models_root, *language_build, None)?;
                Some(WhisperInputs { engine_dir, langid, prompt })
            } else {
                None
            };
            let held = recognition_gate(acpp::backend_key(build.backend()), stop.as_deref())?;
            // Validate at construction, but only a server that actually receives a request needs unloading.
            acpp::open_pinned(repo_root, models_root, build, id, &held, &snapshot)?;
            Box::new(ServerUnloading {
                repo_root: repo_root.clone(),
                models_root: models_root.clone(),
                build,
                id,
                snapshot: snapshot.clone(),
                whisper,
                last: None,
                stop,
            })
        }
    };
    // The heard-language helper and the Parakeet/Nemotron engine both load transcribe.dll the first time recognition
    // needs them; LoadRetry re-attempts a recognition whose only failure was that transient load (#21).
    match choice {
        AsrChoice::Ggml { models_root, build, model } | AsrChoice::Server { models_root, build, model, .. } => {
            let root = if dub_asr::tcpp::told_the_language(model) {
                tcpp_asr::common_root(&snapshot, models_root, *build, None)?
            } else {
                models_root.clone()
            };
            Ok(Box::new(LoadRetry(dub_asr::tcpp::with_heard_language(engine, &root, *build, model))))
        }
        _ => Ok(Box::new(LoadRetry(engine))),
    }
}


/// Retries a recognition whose only failure was a transient library load.
///
/// transcribe.dll (the VoxLingua107 heard-language helper and the Parakeet/Nemotron engine) and its CUDA modules are
/// loaded the instant recognition first needs them. On a busy GPU or a slow or antivirus-scanned disk `LoadLibraryExW`
/// can return nothing with no error of its own, failing a recognition that the same call makes a moment later (#21:
/// the third re-voicing failed on `transcribe.dll: LoadLibraryExW failed`). The library caches on the first success,
/// so a retry only re-runs the load, never the whole session.
struct LoadRetry(Box<dyn dub_asr::AsrEngine>);

const LOAD_RETRIES: usize = 2;

/// A load that failed with no OS error of its own — the transient loader failure, not a missing dependency.
fn transient_library_load(e: &dub_asr::AsrError) -> bool {
    e.to_string().contains("LoadLibraryExW failed")
}

fn retry_load<T>(mut run: impl FnMut() -> Result<T, dub_asr::AsrError>) -> Result<T, dub_asr::AsrError> {
    let mut out = run();
    let mut wait = std::time::Duration::from_millis(250);
    for _ in 0..LOAD_RETRIES {
        match &out {
            Err(e) if transient_library_load(e) => {
                tracing::warn!("recognition: library load failed, retrying in {} ms: {e}", wait.as_millis());
                std::thread::sleep(wait);
                wait *= 2;
                out = run();
            }
            _ => break,
        }
    }
    out
}

/// A batch where the load failed fails every file with the same error (`TcppEngine::many`): retry the whole batch.
fn retry_load_batch<T>(mut run: impl FnMut() -> Vec<Result<T, dub_asr::AsrError>>) -> Vec<Result<T, dub_asr::AsrError>> {
    let mut out = run();
    let mut wait = std::time::Duration::from_millis(250);
    for _ in 0..LOAD_RETRIES {
        if out.iter().any(|r| matches!(r, Err(e) if transient_library_load(e))) {
            tracing::warn!("recognition: library load failed, retrying the batch in {} ms", wait.as_millis());
            std::thread::sleep(wait);
            wait *= 2;
            out = run();
        } else {
            break;
        }
    }
    out
}

impl dub_asr::AsrEngine for LoadRetry {
    fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<dub_asr::Segment>, dub_asr::AsrError> {
        retry_load(|| self.0.transcribe(wav, lang))
    }

    fn transcribe_turns(&mut self, wav: &Path, turns: &[dub_asr::Turn], lang: &str) -> Result<Vec<dub_asr::SpeakerSegment>, dub_asr::AsrError> {
        retry_load(|| self.0.transcribe_turns(wav, turns, lang))
    }

    fn transcribe_many(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<String, dub_asr::AsrError>> {
        retry_load_batch(|| self.0.transcribe_many(files, lang))
    }

    fn transcribe_many_words(&mut self, files: &[PathBuf], lang: &str) -> Vec<Result<Vec<dub_asr::Word>, dub_asr::AsrError>> {
        retry_load_batch(|| self.0.transcribe_many_words(files, lang))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(last.is_none());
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
        std::env::set_var("DUB_ASR_BACKEND", crate::engines::models::stage_backend(&models, "asr_backend"));
        let choice = crate::app::recognition::choice(&root, &models, "auto", "test").unwrap();
        let mut asr = build_engine(&choice, None).unwrap();
        let heard = asr.transcribe(Path::new(&std::env::var("ASR_WAV").expect("ASR_WAV")), "auto").unwrap();
        let text = dub_asr::join_text(heard.iter().map(|s| s.text.as_str()));
        eprintln!("{} {text}", choice.label());
        assert!(text.contains(&std::env::var("ASR_EXPECT").expect("ASR_EXPECT")), "{text}");
    }
}
