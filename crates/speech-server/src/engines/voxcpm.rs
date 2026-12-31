//! VoxCPM2 on the audio.cpp server: an offline 48 kHz voice cloned from a prepared reference WAV. The server reads
//! the base GGUF by content-keyed session, and dropping this model frees it there.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use acpp_server::asset::Build;
use acpp_server::Backend;
use serde_json::{json, Map, Value};

use super::{acpp, tts_host};
use crate::engines::models::{self, VoxSource};

const SAMPLE_RATE: u32 = 48_000;
const SPEECH_STALL: Duration = Duration::from_secs(120);
const ATTEMPTS: usize = 3;
const NUM_INFERENCE_STEPS: u64 = 10;
const GUIDANCE_SCALE: f64 = 2.0;
const OPTION_KEYS: [&str; 5] = ["seed", "max_tokens", "num_inference_steps", "guidance_scale", "retry_badcase"];

pub(crate) fn load_failed(error: impl std::fmt::Display) -> String {
    t!("render-voxcpm-load-failed", error = error.to_string())
}

fn source_error(models_root: &Path, error: String) -> String {
    let missing = t!(
        "render-voxcpm-model-missing",
        path = speech_engines::voxcpm::gguf(models_root).display().to_string()
    );
    if error == missing {
        error
    } else {
        load_failed(error)
    }
}

/// Window readiness is not an authorization to start a process. Reacquire
/// both selections and check the live server capabilities on every launch.
pub(crate) fn available(repo: &Path, models_root: &Path) -> bool {
    let Ok(snapshot) = acpp::audio_snapshot(repo) else { return false };
    match snapshot.inspect(repo, acpp::VOXCPM2, speech_setup::VOXCPM2_FILE.dest_rel) {
        Err(_) => false,
        Ok(None) => speech_engines::voxcpm::installed(models_root),
        Ok(Some(_)) => {
            let Ok(build) = acpp::build_for(models::server_choice(models_root, "tts_backend")) else { return false };
            snapshot.belongs_to(repo, models_root) && snapshot.has_voice_server(build)
                && acpp::program_in(&snapshot, build).is_ok_and(|p| p.managed && p.ready(repo, build))
        }
    }
}

pub(crate) fn current_source(models_root: &Path) -> Result<VoxSource, String> {
    models::voxcpm_source(models_root).map_err(|error| source_error(models_root, error))
}

pub(crate) fn ensure_key(source: &VoxSource, expected_key: &str) -> Result<(), String> {
    if source.key != expected_key {
        return Err(load_failed(format!(
            "VoxCPM2: expected model key does not match {}",
            source.gguf.display()
        )));
    }
    Ok(())
}

pub(crate) fn verify_source(models_root: &Path, expected_key: &str) -> Result<(), String> {
    let source = current_source(models_root)?;
    ensure_key(&source, expected_key)
}

pub(crate) fn speak_options(seed: u64, max_tokens: u32) -> Map<String, Value> {
    let mut options = Map::new();
    options.insert("seed".into(), json!(seed));
    if max_tokens > 0 {
        options.insert("max_tokens".into(), json!(max_tokens));
    }
    options.insert("num_inference_steps".into(), json!(NUM_INFERENCE_STEPS));
    options.insert("guidance_scale".into(), json!(GUIDANCE_SCALE));
    options.insert("retry_badcase".into(), json!(true));
    options
}

fn normalized_options(options: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    for key in options.keys() {
        if !OPTION_KEYS.contains(&key.as_str()) {
            return Err(load_failed(format!("VoxCPM2: unsupported request option {key}")));
        }
    }
    let seed = options
        .get("seed")
        .and_then(Value::as_u64)
        .ok_or_else(|| load_failed("VoxCPM2: seed must be a non-negative integer"))?;
    let mut out = Map::new();
    out.insert("seed".into(), json!(seed));
    if let Some(value) = options.get("max_tokens") {
        let max_tokens = value
            .as_u64()
            .filter(|value| *value > 0)
            .ok_or_else(|| load_failed("VoxCPM2: max_tokens must be positive"))?;
        out.insert("max_tokens".into(), json!(max_tokens));
    }
    let steps = match options.get("num_inference_steps") {
        Some(value) => value
            .as_u64()
            .filter(|value| *value == NUM_INFERENCE_STEPS)
            .ok_or_else(|| load_failed("VoxCPM2: num_inference_steps must be 10"))?,
        None => NUM_INFERENCE_STEPS,
    };
    out.insert("num_inference_steps".into(), json!(steps));
    let guidance = match options.get("guidance_scale") {
        Some(value) => value
            .as_f64()
            .filter(|value| *value == GUIDANCE_SCALE)
            .ok_or_else(|| load_failed("VoxCPM2: guidance_scale must be 2.0"))?,
        None => GUIDANCE_SCALE,
    };
    out.insert("guidance_scale".into(), json!(guidance));
    let retry = match options.get("retry_badcase") {
        Some(Value::Bool(true)) | None => true,
        Some(_) => return Err(load_failed("VoxCPM2: retry_badcase must be true")),
    };
    out.insert("retry_badcase".into(), json!(retry && !tts_host::single_shot()));
    Ok(out)
}

pub(crate) fn request_body(
    text: &str,
    lang: &str,
    reference: &Path,
    reference_text: Option<&str>,
    options: Map<String, Value>,
) -> Value {
    let mut body = json!({
        "model": acpp::VOXCPM2,
        "input": text,
        "response_format": "wav",
        "voice_ref": { "type": "path", "path": reference.to_string_lossy() },
        "options": options,
    });
    if !lang.is_empty() && lang != "auto" {
        body["language"] = json!(lang);
    }
    if let Some(transcript) = reference_text.map(str::trim).filter(|text| !text.is_empty()) {
        body["reference_text"] = json!(transcript);
        // audio.cpp forwards the options object, not arbitrary top-level fields.
        body["options"]["ultimate_clone"] = json!(true);
    } else if let Some(options) = body["options"].as_object_mut() {
        options.remove("ultimate_clone");
    }
    body
}

fn required_reference(reference: Option<&Path>) -> Result<&Path, String> {
    reference.ok_or_else(|| t!("render-voxcpm-needs-voice"))
}

fn render(
    cancel: &AtomicBool,
    mut prepare: impl FnMut() -> Result<String, String>,
    body: &Value,
    piece: &mut dyn FnMut(&[f32]),
) -> Result<Vec<f32>, String> {
    let attempts = if tts_host::single_shot() { 1 } else { ATTEMPTS };
    for attempt in 1..=attempts {
        tts_host::remaining(SPEECH_STALL)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        let base = prepare()?;
        if cancel.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        let result = acpp::request_wav_rate(&format!("{base}/v1/audio/speech"), body, SPEECH_STALL, cancel);
        tts_host::remaining(SPEECH_STALL)?;
        match result {
            Ok((samples, rate)) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(crate::jobs::CANCELLED.into());
                }
                if rate != SAMPLE_RATE {
                    return Err(load_failed(format!(
                        "VoxCPM2: audiocpp_server answered {rate} Hz, expected {SAMPLE_RATE} Hz"
                    )));
                }
                if samples.is_empty() {
                    return Err(load_failed("VoxCPM2: audiocpp_server returned an empty WAV"));
                }
                piece(&samples);
                return Ok(samples);
            }
            Err(error) if error == crate::jobs::CANCELLED || cancel.load(Ordering::SeqCst) => {
                return Err(crate::jobs::CANCELLED.into());
            }
            Err(error) if error.starts_with(acpp::TRANSPORT_ERROR) && attempt < attempts => {
                tracing::warn!("VoxCPM2: attempt {attempt} of {ATTEMPTS} lost the connection before a WAV: {error}");
            }
            Err(error) => return Err(load_failed(error)),
        }
    }
    unreachable!("the attempt loop returns on its last pass")
}

/// VoxCPM2 on the audio.cpp server; dropping it frees its memory there.
pub(crate) struct Model {
    connection: acpp::SpeechServer,
    source: VoxSource,
    repo_root: PathBuf,
    models_root: PathBuf,
    rate: u32,
    cancel: Mutex<Arc<AtomicBool>>,
}

impl Model {
    pub(crate) fn load_for(repo_root: &Path, models_root: &Path, source: VoxSource, build: Build) -> Result<Self, String> {
        let (connection, rate) = acpp::SpeechServer::load_on(repo_root, models_root, build, acpp::VOXCPM2)
            .map_err(load_failed)?;
        let config = connection.current();
        if !config.config().models.iter().any(|entry| entry.id == acpp::VOXCPM2 && entry.path == source.gguf) {
            return Err(load_failed("generation_changed"));
        }
        if rate != SAMPLE_RATE {
            return Err(load_failed(format!(
                "VoxCPM2: audiocpp_server reports {rate} Hz, expected {SAMPLE_RATE} Hz"
            )));
        }
        Ok(Self {
            connection,
            source,
            repo_root: repo_root.to_path_buf(),
            models_root: models_root.to_path_buf(),
            rate,
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
        })
    }

    pub(crate) fn backend(&self) -> Backend {
        self.connection.backend()
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.rate
    }

    pub(crate) fn cancel(&self) {
        let token = self.cancel.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        token.store(true, Ordering::SeqCst);
    }

    fn verify_source(&self) -> Result<(), String> {
        verify_source(&self.models_root, &self.source.key)
    }

    fn refresh_base(&self, held: &MutexGuard<'_, ()>, token: &AtomicBool) -> Result<String, String> {
        let server = match self.connection.refresh(held, token) {
            Ok(server) => server,
            Err(error) => {
                if token.load(Ordering::SeqCst) {
                    return Err(crate::jobs::CANCELLED.into());
                }
                return match self.verify_source() {
                    Err(source) => Err(source),
                    Ok(()) => Err(load_failed(error)),
                };
            }
        };
        if !server.config().models.iter().any(|entry| entry.id == acpp::VOXCPM2 && entry.path == self.source.gguf) {
            return Err(load_failed("generation_changed"));
        }
        self.verify_source()?;
        acpp::speech_session(&server, acpp::VOXCPM2)?;
        let config_path = server.config().config_path();
        Self::base(&config_path)
    }

    fn base(path: &Path) -> Result<String, String> {
        let text = std::fs::read_to_string(path).map_err(|error| load_failed(format!("{}: {error}", path.display())))?;
        let config: Value = serde_json::from_str(&text).map_err(|error| load_failed(format!("{}: {error}", path.display())))?;
        let port = config["port"]
            .as_u64()
            .filter(|port| (1..=65535).contains(port))
            .ok_or_else(|| load_failed(format!("{}: invalid port", path.display())))?;
        Ok(format!("http://127.0.0.1:{port}"))
    }

    pub(crate) fn speak(
        &self,
        text: &str,
        lang: &str,
        reference: Option<&Path>,
        reference_text: Option<&str>,
        options: Map<String, Value>,
        piece: &mut dyn FnMut(&[f32]),
    ) -> Result<Vec<f32>, String> {
        let reference = required_reference(reference)?;
        let options = normalized_options(&options)?;
        let token = Arc::new(AtomicBool::new(false));
        *self.cancel.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = token.clone();
        let held = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.backend()), &token)?;
        tts_host::admitted()?;
        let prepared = acpp::prepared_reference(&acpp::reference_cache(&self.repo_root), reference).map_err(load_failed)?;
        let body = request_body(text, lang, &prepared, reference_text, options);
        render(&token, || self.refresh_base(&held, &token), &body, piece)
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        acpp::defer_unload(self.connection.current(), &[acpp::VOXCPM2]);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::time::Instant;

    fn valid_gguf(byte: u8) -> Vec<u8> {
        let mut data = vec![byte; 4096];
        data[..4].copy_from_slice(b"GGUF");
        data
    }

    fn write_gguf(root: &Path, data: &[u8]) -> PathBuf {
        let path = speech_engines::voxcpm::gguf(root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        path
    }

    fn serve_once(bytes: Vec<u8>) -> (String, std::thread::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut socket, line, request) = acpp::tests::receive(&listener);
            assert!(line.starts_with("POST /v1/audio/speech "), "{line}");
            let body: Value = serde_json::from_slice(&request).unwrap();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            socket.write_all(&bytes).unwrap();
            body
        });
        (base, handle)
    }

    fn serve_reset_then_wav(bytes: Vec<u8>) -> (String, std::thread::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (first, line, _) = acpp::tests::receive(&listener);
            assert!(line.starts_with("POST /v1/audio/speech "), "{line}");
            drop(first);
            let (mut second, line, request) = acpp::tests::receive(&listener);
            assert!(line.starts_with("POST /v1/audio/speech "), "{line}");
            let body: Value = serde_json::from_slice(&request).unwrap();
            write!(
                second,
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            second.write_all(&bytes).unwrap();
            body
        });
        (base, handle)
    }

    fn request_json() -> Value {
        json!({
            "model": "voxcpm2",
            "input": "Проверка.",
            "response_format": "wav",
            "options": speak_options(7, 128),
        })
    }

    pub(crate) fn guarded_request(base: String, stop: &AtomicBool) -> Result<usize, String> {
        let options = normalized_options(&speak_options(7, 128))?;
        let body = request_body("test", "en", Path::new("test.wav"), None, options);
        let mut calls = 0;
        let mut heard = 0;
        let result = render(stop, || {
            calls += 1;
            assert!(calls <= if tts_host::single_shot() { 1 } else { 2 });
            Ok(base.clone())
        }, &body, &mut |samples| heard += samples.len());
        if result.is_err() {
            assert_eq!(heard, 0);
        }
        result.map(|samples| {
            assert_eq!(heard, samples.len());
            calls
        })
    }

    #[test]
    fn request_options_keep_only_the_supported_voxcpm_values() {
        let allowed = normalized_options(&speak_options(42, 128)).unwrap();
        assert_eq!(allowed["seed"], json!(42));
        assert_eq!(allowed["max_tokens"], json!(128));
        assert_eq!(allowed["num_inference_steps"], json!(10));
        assert_eq!(allowed["guidance_scale"], json!(2.0));
        assert_eq!(allowed["retry_badcase"], json!(true));

        let without_cap = normalized_options(&speak_options(42, 0)).unwrap();
        assert!(!without_cap.contains_key("max_tokens"));

        let fixed = Map::from_iter([("seed".into(), json!(7))]);
        assert_eq!(normalized_options(&fixed).unwrap(), speak_options(7, 0));

        for bad in [
            Map::from_iter([("seed".into(), json!(7)), ("voxcpm_adapter".into(), json!({"mode":"use","adapter_id":"id"}))]),
            Map::from_iter([("seed".into(), json!(7)), ("lora".into(), json!("weights.safetensors"))]),
            Map::from_iter([("seed".into(), json!(7)), ("temperature".into(), json!(0.8))]),
            Map::from_iter([("seed".into(), json!(7)), ("max_tokens".into(), json!(0))]),
            Map::from_iter([("seed".into(), json!("7"))]),
            Map::from_iter([("seed".into(), json!(7)), ("num_inference_steps".into(), json!(9))]),
            Map::from_iter([("seed".into(), json!(7)), ("guidance_scale".into(), json!(1.5))]),
            Map::from_iter([("seed".into(), json!(7)), ("retry_badcase".into(), json!(false))]),
            Map::new(),
        ] {
            let error = normalized_options(&bad).unwrap_err();
            assert!(error.contains("VoxCPM2"), "{error}");
        }
    }

    #[test]
    fn request_body_uses_an_existing_prepared_voice_with_optional_transcript() {
        let root = tempfile::tempdir().unwrap();
        let voice = root.path().join("voice.wav");
        let tone: Vec<f32> = (0..44_100 * 2).map(|i| 0.1 * (i as f32 * 0.03).sin()).collect();
        crate::audio::wavio::write_mono_f32(&voice, &tone, 44_100).unwrap();
        let prepared = acpp::prepared_reference(&acpp::reference_cache(root.path()), &voice).unwrap();
        assert!(prepared.is_file());
        let options = normalized_options(&speak_options(19, 200)).unwrap();

        let with_text = request_body("Привет.", "ru", &prepared, Some("  Образец голоса.  "), options.clone());
        assert_eq!(with_text["model"], json!("voxcpm2"));
        assert_eq!(with_text["input"], json!("Привет."));
        assert_eq!(with_text["response_format"], json!("wav"));
        assert_eq!(with_text["voice_ref"], json!({ "type": "path", "path": prepared.to_string_lossy() }));
        assert_eq!(with_text["language"], json!("ru"));
        assert_eq!(with_text["reference_text"], json!("Образец голоса."));
        assert!(with_text.get("ultimate_clone").is_none());
        let mut clone_options = options.clone();
        clone_options.insert("ultimate_clone".into(), json!(true));
        assert_eq!(with_text["options"], json!(clone_options));

        for (lang, transcript) in [("auto", None), ("", Some("   "))] {
            let without = request_body("Привет.", lang, &prepared, transcript, clone_options.clone());
            assert!(without.get("language").is_none());
            assert!(without.get("reference_text").is_none());
            assert!(without.get("ultimate_clone").is_none());
            assert_eq!(without["options"], json!(options));
        }
    }

    #[test]
    fn a_missing_reference_is_refused_before_any_request() {
        assert_eq!(required_reference(None).unwrap_err(), t!("render-voxcpm-needs-voice"));
    }

    #[test]
    fn source_key_check_detects_same_metadata_replacement_and_a_missing_gguf() {
        let root = tempfile::tempdir().unwrap();
        let path = write_gguf(root.path(), &valid_gguf(0));
        let source = current_source(root.path()).unwrap();
        verify_source(root.path(), &source.key).unwrap();
        let before = std::fs::metadata(&path).unwrap();
        let modified = before.modified().unwrap();

        let mut changed = valid_gguf(0);
        changed[2048] = 1;
        std::fs::write(&path, &changed).unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!((after.len(), after.modified().unwrap()), (before.len(), modified));
        let error = verify_source(root.path(), &source.key).unwrap_err();
        assert_eq!(
            error,
            load_failed(format!("VoxCPM2: expected model key does not match {}", path.display()))
        );
        let next = current_source(root.path()).unwrap();
        assert_ne!(source.key, next.key);
        verify_source(root.path(), &next.key).unwrap();

        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            verify_source(root.path(), &next.key).unwrap_err(),
            t!("render-voxcpm-model-missing", path = path.display().to_string())
        );
    }

    #[test]
    fn a_48k_wav_is_returned_once_and_its_request_is_the_standard_speech_route() {
        let wav = crate::audio::wavio::encode_wav(&[0.25, -0.25, 0.5, 0.0], SAMPLE_RATE as i32, 1);
        let (base, server) = serve_once(wav);
        let body = request_json();
        let mut calls = 0;
        let mut heard = Vec::new();
        let samples = render(
            &AtomicBool::new(false),
            || Ok(base.clone()),
            &body,
            &mut |piece| {
                calls += 1;
                heard.extend_from_slice(piece);
            },
        )
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(heard.len(), 4);
        for (actual, expected) in heard.iter().zip([0.25, -0.25, 0.5, 0.0]) {
            assert!((actual - expected).abs() < 1e-3, "{actual} != {expected}");
        }
        assert_eq!(samples.len(), 4);
        let sent = server.join().unwrap();
        assert_eq!(sent["model"], "voxcpm2");
        assert_eq!(sent["input"], "Проверка.");
        assert_eq!(sent["response_format"], "wav");
    }

    #[test]
    fn a_reset_connection_is_retried_after_the_checked_reconnect_but_never_after_cancel() {
        let wav = crate::audio::wavio::encode_wav(&[0.2; 8], SAMPLE_RATE as i32, 1);
        let (base, server) = serve_reset_then_wav(wav);
        let body = request_json();
        let checks = std::cell::Cell::new(0);
        let mut calls = 0;
        let samples = render(
            &AtomicBool::new(false),
            || {
                checks.set(checks.get() + 1);
                Ok(base.clone())
            },
            &body,
            &mut |_| calls += 1,
        )
        .unwrap();
        assert_eq!(checks.get(), 2);
        assert_eq!(calls, 1);
        assert_eq!(samples.len(), 8);
        assert_eq!(server.join().unwrap()["model"], "voxcpm2");
    }

    #[test]
    fn a_reconnect_that_finds_the_expected_key_changed_does_not_send_the_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (first, line, _) = acpp::tests::receive(&listener);
            assert!(line.starts_with("POST /v1/audio/speech "), "{line}");
            drop(first);
        });
        let body = request_json();
        let checks = std::cell::Cell::new(0);
        let changed = load_failed("VoxCPM2: expected model key does not match model.gguf");
        let error = render(
            &AtomicBool::new(false),
            || {
                checks.set(checks.get() + 1);
                if checks.get() == 1 {
                    Ok(base.clone())
                } else {
                    Err(changed.clone())
                }
            },
            &body,
            &mut |_| panic!("a changed model must not reach the callback"),
        )
        .unwrap_err();
        assert_eq!(checks.get(), 2);
        assert_eq!(error, changed);
        server.join().unwrap();
    }

    #[test]
    fn unsupported_rate_empty_or_damaged_wav_is_never_a_success_and_never_calls_piece() {
        let cases = [
            (crate::audio::wavio::encode_wav(&[0.1; 480], 44_100, 1), "44100"),
            (crate::audio::wavio::encode_wav(&[], SAMPLE_RATE as i32, 1), "WAV"),
            (b"not a wav".to_vec(), "WAV"),
        ];
        for (bytes, evidence) in cases {
            let (base, server) = serve_once(bytes);
            let mut calls = 0;
            let error = render(
                &AtomicBool::new(false),
                || Ok(base.clone()),
                &request_json(),
                &mut |_| calls += 1,
            )
            .unwrap_err();
            assert!(error.contains("VoxCPM2"), "{error}");
            assert!(error.contains(evidence), "{error}");
            assert_eq!(calls, 0);
            server.join().unwrap();
        }
    }

    #[test]
    fn cancellation_while_waiting_for_the_gate_or_first_byte_never_retries_or_calls_piece() {
        let key = "voxcpm-gate-cancel-test";
        let held = acpp::one_at_a_time(key);
        let cancel = Arc::new(AtomicBool::new(false));
        let (ready, waiting) = mpsc::channel();
        let (done, result) = mpsc::channel();
        let wait_cancel = cancel.clone();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                ready.send(()).unwrap();
                let held = acpp::one_at_a_time_or_cancel(key, &wait_cancel).map(|_| ());
                done.send(held).unwrap();
            });
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(60) {
                std::thread::yield_now();
            }
            cancel.store(true, Ordering::SeqCst);
            assert_eq!(result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });
        drop(held);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Arc::new(format!("http://{}", listener.local_addr().unwrap()));
        let cancel = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let (accepted, first_byte) = mpsc::channel();
        let (done, result) = mpsc::channel();
        let request_cancel = cancel.clone();
        let request_calls = calls.clone();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let (mut socket, line, _) = acpp::tests::receive(&listener);
                assert!(line.starts_with("POST /v1/audio/speech "), "{line}");
                accepted.send(()).unwrap();
                let mut byte = [0u8; 1];
                let _ = socket.read(&mut byte);
            });
            scope.spawn(move || {
                let mut piece = |_ : &[f32]| {
                    request_calls.fetch_add(1, Ordering::SeqCst);
                };
                let reply = render(
                    &request_cancel,
                    || Ok((*base).clone()),
                    &request_json(),
                    &mut piece,
                );
                done.send(reply).unwrap();
            });
            first_byte.recv_timeout(Duration::from_secs(5)).unwrap();
            cancel.store(true, Ordering::SeqCst);
            assert_eq!(result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
