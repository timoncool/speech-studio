//! Audio8 TTS (arktts DualAR) on the audio.cpp server: a compact multilingual voice that clones zero-shot from a
//! reference and its transcript, at 44.1 kHz mono. The server reads the standalone GGUF
//! (`Audio8-TTS-Realistic-Air-Q8_0.gguf`) in place, on the build of the voicing device (`tts_backend`); dropping the
//! model frees its memory there. Only servers advertising codec chunks for this model stream the phrase.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use acpp_server::{AcppError, Backend, Flow, SpeechRequest, VoiceRef};
use serde_json::{json, Map, Value};

use super::{acpp, tts_host};
use super::profiles::{ProfileSelection, synthesis::Session};

pub use speech_engines::audio8::*;

pub(crate) fn resolved(repo: &Path, library: &Path) -> Result<std::path::PathBuf, String> {
    let snapshot = acpp::audio_snapshot(repo)?;
    match snapshot.inspect(repo, acpp::AUDIO8, &format!("models/audio8/{GGUF}"))
        .map_err(|e| format!("audio8: {e:#}"))?
    {
        None => Ok(gguf(library)),
        Some(path) if snapshot.belongs_to(repo, library) => Ok(path),
        Some(_) => Err("selection_changed".into()),
    }
}

/// The model ends every phrase with one codec frame (2048 samples at 44.1 kHz) that is not speech: after the voice
/// has died away it holds a burst, heard as a click at the end of the take.
const TERMINAL_FRAME: usize = 2048;
const CODEC_RATE: usize = 44_100;

/// How many of `len` samples at `rate` are the phrase itself, without the terminal frame.
fn spoken(len: usize, rate: u32) -> usize {
    len.saturating_sub(TERMINAL_FRAME * rate as usize / CODEC_RATE)
}
/// The longest wait for the next piece of a phrase; the first one also waits for the model to load.
const SPEECH_STALL: Duration = Duration::from_secs(120);
/// Total requests including the initial one.
const ATTEMPTS: usize = 3;
const CHUNK_FRAMES: &str = "stream_chunk_frames";

fn supports_chunks(bytes: &[u8]) -> Result<bool, String> {
    let models: Value = serde_json::from_slice(bytes).map_err(|e| format!("audiocpp_server /v1/models: {e}"))?;
    let data = models["data"].as_array().ok_or("audiocpp_server /v1/models: invalid data")?;
    let mut matching = data.iter().filter(|model| model["id"] == acpp::AUDIO8);
    let model = matching.next().ok_or("audiocpp_server /v1/models: missing audio8")?;
    if matching.next().is_some() {
        return Err("audiocpp_server /v1/models: duplicate audio8".into());
    }
    let params = model["params"].as_array().ok_or("audiocpp_server /v1/models: invalid audio8 params")?;
    let mut supported = false;
    for param in params {
        let name = param["name"].as_str().filter(|s| !s.trim().is_empty()).ok_or("audiocpp_server /v1/models: invalid audio8 parameter")?;
        supported |= name == CHUNK_FRAMES;
    }
    Ok(supported)
}

pub(super) fn request(
    base: &str, mut req: SpeechRequest, cancel: &AtomicBool, emit: &mut dyn FnMut(&[f32]) -> Flow,
    stream: impl FnOnce(&SpeechRequest, &mut dyn FnMut(&[f32]) -> Flow) -> Result<usize, AcppError>,
) -> Result<(), String> {
    let models = acpp::request_local(&format!("{base}/v1/models?include_params=true"), None, tts_host::remaining(req.stall)?, cancel)?;
    let chunks = supports_chunks(&models)?;
    if chunks {
        return codec_stream(req, cancel, emit, stream);
    }
    req.stall = tts_host::remaining(req.stall)?;
    if cancel.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    if req.options.contains_key(CHUNK_FRAMES) {
        return Err("unsupported_mode".into());
    }
    tracing::info!("Audio8: {base} does not advertise {CHUNK_FRAMES} for audio8; requesting a whole WAV");
    let Some(VoiceRef::Path(path)) = req.voice_ref else {
        return Err(t!("render-audio8-needs-voice"));
    };
    let mut body = json!({
        "model": req.model, "input": req.input, "response_format": "wav",
        "voice_ref": { "type": "path", "path": path.to_string_lossy() },
    });
    if let Some(text) = req.reference_text {
        body["reference_text"] = json!(text);
    }
    if let Some(language) = req.language {
        body["language"] = json!(language);
    }
    if !req.options.is_empty() {
        body["options"] = Value::Object(req.options);
    }
    let (samples, rate) = acpp::request_wav_rate(&format!("{base}/v1/audio/speech"), &body, req.stall, cancel)?;
    if rate as usize != CODEC_RATE || samples.len() <= TERMINAL_FRAME {
        return Err(format!("Audio8: invalid WAV ({} samples at {rate} Hz)", samples.len()));
    }
    emit(&samples);
    Ok(())
}

pub(super) fn codec_stream(
    mut req: SpeechRequest, cancel: &AtomicBool, emit: &mut dyn FnMut(&[f32]) -> Flow,
    stream: impl FnOnce(&SpeechRequest, &mut dyn FnMut(&[f32]) -> Flow) -> Result<usize, AcppError>,
) -> Result<(), String> {
    req.stall = tts_host::remaining(req.stall)?;
    if cancel.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    req.options.insert(CHUNK_FRAMES.into(), json!(8));
    let mut received = 0;
    let mut invalid = false;
    let result = stream(&req, &mut |delta| {
        if invalid || cancel.load(Ordering::SeqCst) {
            return Flow::Stop;
        }
        if delta.iter().any(|s| !s.is_finite()) {
            invalid = true;
            return Flow::Stop;
        }
        received += delta.len();
        emit(delta)
    });
    if cancel.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    let reported = result.map_err(|e| match e {
        AcppError::Io(_) | AcppError::Stalled { .. } | AcppError::Exited { .. } => format!("{}{e}", acpp::TRANSPORT_ERROR),
        _ => acpp::localize(&e),
    })?;
    if invalid || reported != received || received <= TERMINAL_FRAME {
        return Err(format!("Audio8: invalid codec stream ({received}/{reported} samples)"));
    }
    Ok(())
}

pub(super) fn render(
    rate: u32, cancel: &AtomicBool, piece: &mut dyn FnMut(&[f32]),
    mut ask: impl FnMut(&mut dyn FnMut(&[f32]) -> Flow) -> Result<(), String>,
) -> Result<Vec<f32>, String> {
    let mut attempt = 0;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        tts_host::remaining(SPEECH_STALL)?;
        attempt += 1;
        let mut samples = Vec::new();
        let mut sent = 0;
        let result = ask(&mut |delta| {
            if cancel.load(Ordering::SeqCst) || tts_host::remaining(SPEECH_STALL).is_err() {
                return Flow::Stop;
            }
            samples.extend_from_slice(delta);
            // Any delta can contain the final frame, even if the frame spans several deltas.
            let ready = spoken(samples.len(), rate);
            if ready > sent {
                piece(&samples[sent..ready]);
                sent = ready;
            }
            if cancel.load(Ordering::SeqCst) { Flow::Stop } else { Flow::Continue }
        });
        if cancel.load(Ordering::SeqCst) {
            return Err(crate::jobs::CANCELLED.into());
        }
        tts_host::remaining(SPEECH_STALL)?;
        match result {
            Ok(()) => {
                if sent == 0 && tts_host::single_shot() {
                    return Err("Audio8: empty speech response".into());
                }
                samples.truncate(sent);
                return Ok(samples);
            }
            Err(e) if !tts_host::single_shot() && sent == 0 && attempt < ATTEMPTS && e.starts_with(acpp::TRANSPORT_ERROR) => {
                tracing::warn!("Audio8: attempt {attempt} of {ATTEMPTS} dropped before the first sample: {e}");
            }
            Err(e) => return Err(e),
        }
    }
}

/// Audio8 TTS on the audio.cpp server; dropping it frees its memory there.
pub struct Model {
    profile: Option<Session>,
    handler: std::sync::Mutex<Option<Box<dyn super::profiles::slots::Session<super::profiles::slots::Tts>>>>,
    connection: acpp::SpeechServer,
    repo_root: PathBuf,
    rate: u32,
    /// The token of the phrase in flight: a cancelled phrase keeps its own token, so a later phrase cannot clear it.
    cancel: std::sync::Mutex<Arc<AtomicBool>>,
}

impl Model {
    /// On the build of the voicing device chosen in the settings (`tts_backend`; «auto» — see [`crate::engines::acpp::build_for`]).
    pub fn load(repo_root: &Path, models_root: &Path) -> Result<Model, String> {
        Self::load_selected(repo_root, models_root, None)
    }

    pub(super) fn load_selected(repo_root: &Path, models_root: &Path, profile: Option<&Session>) -> Result<Model, String> {
        crate::jobs::check_cancelled()?;
        let gguf = match profile {
            Some(session) => session.path.clone(),
            None => resolved(repo_root, models_root)?,
        };
        if !gguf.is_file() {
            return Err(t!("render-audio8-model-missing", path = gguf.display().to_string()));
        }
        let _selection = crate::speech::SpeechPaths::queued_backend(models_root)?;
        let (connection, rate) = match profile {
            Some(session) => acpp::SpeechServer::load_profile(repo_root, models_root, session)?,
            None => acpp::SpeechServer::load(repo_root, models_root, acpp::AUDIO8)?,
        };
        if rate as usize != CODEC_RATE {
            return Err(format!("Audio8: unexpected sample rate {rate}"));
        }
        Ok(Model { profile: profile.cloned(), handler: Default::default(), connection,
            repo_root: repo_root.to_path_buf(), rate, cancel: std::sync::Mutex::new(Arc::new(AtomicBool::new(false))) })
    }

    pub fn backend(&self) -> Backend {
        self.connection.backend()
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Stops the phrase being spoken at its next piece.
    pub fn cancel(&self) {
        let token = self.cancel.lock().unwrap_or_else(|p| p.into_inner()).clone();
        token.store(true, Ordering::SeqCst);
    }

    /// The returned phrase is the concatenation of its live pieces, not a second synthesis.
    pub fn speak(&self, text: &str, lang: &str, reference: Option<&Path>, reference_text: Option<&str>, options: Map<String, Value>, piece: &mut dyn FnMut(&[f32])) -> Result<Vec<f32>, String> {
        self.speak_selected(text, lang, reference, reference_text, options, None, piece)
    }

    pub(super) fn speak_selected(&self, text: &str, lang: &str, reference: Option<&Path>, reference_text: Option<&str>,
        options: Map<String, Value>, selection: Option<&ProfileSelection>, piece: &mut dyn FnMut(&[f32])) -> Result<Vec<f32>, String>
    {
        let reference = reference.ok_or_else(|| t!("render-audio8-needs-voice"))?;
        let token = Arc::new(AtomicBool::new(false));
        *self.cancel.lock().unwrap_or_else(|p| p.into_inner()) = token.clone();
        let held = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.backend()), &token)?;
        tts_host::admitted()?;
        let prepared = acpp::prepared_reference(&acpp::reference_cache(&self.repo_root), reference)?;
        let req = SpeechRequest {
            model: acpp::AUDIO8.into(),
            input: text.into(),
            voice_ref: Some(VoiceRef::Path(prepared)),
            reference_text: reference_text.filter(|t| !t.trim().is_empty()).map(str::to_string),
            language: (!lang.is_empty() && lang != "auto").then(|| lang.to_string()),
            options,
            stall: SPEECH_STALL,
        };
        render(self.rate, &token, piece, |emit| {
            let mut req = req.clone();
            let server = match (&self.profile, selection) {
                (Some(profile), Some(selection)) => {
                    let server = self.connection.refresh_profile(&held, &token, profile)?;
                    let mut handler = self.handler.lock().map_err(|_| "session_unavailable")?;
                    req = profile.request(server.config(), selection, &token, &mut handler, req)?;
                    server
                }
                (None, None) => self.connection.refresh(&held, &token)?,
                _ => return Err("route_changed".into()),
            };
            acpp::speech_session(&server, acpp::AUDIO8)?;
            // profile.request has already verified both session support and the codec
            // transport on this server. A second probe must not downgrade it to WAV.
            if selection.is_some_and(ProfileSelection::audio8_incremental) {
                return codec_stream(req, &token, emit, |req, emit| {
                    server.speech_stream(req, &token, emit).map(|done| done.samples)
                });
            }
            let base = Self::base(&server.config().config_path())?;
            request(&base, req, &token, emit, |req, emit| {
                server.speech_stream(req, &token, emit).map(|done| done.samples)
            })
        })
    }

    /// The server's address, from the port its config file carries (the client keeps it to itself).
    fn base(path: &Path) -> Result<String, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let config: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let port = config["port"].as_u64().filter(|p| (1..=65535).contains(p))
            .ok_or_else(|| format!("{}: invalid port", path.display()))?;
        Ok(format!("http://127.0.0.1:{port}"))
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        acpp::defer_unload(self.connection.current(), &[acpp::AUDIO8]);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    pub(crate) fn dropped_stream() -> Result<Vec<f32>, String> {
        let mut requests = 0;
        render(44_100, &AtomicBool::new(false), &mut |_| panic!("published empty stream"), |emit| {
            requests += 1;
            assert_eq!(requests, 1);
            assert_eq!(emit(&[]), Flow::Continue);
            Err(format!("{}reset", acpp::TRANSPORT_ERROR))
        })
    }

    #[test]
    fn only_the_selected_models_own_valid_params_can_choose_a_transport() {
        let other = json!({"id":"other", "params":[{"name": CHUNK_FRAMES}]});
        let check = |data| supports_chunks(json!({"data":data}).to_string().as_bytes());
        assert_eq!(check(json!([other, {"id":"audio8","params":[]} ])), Ok(false));
        assert_eq!(check(json!([other, {"id":"audio8","params":[{"name":"stream_frames_per_event"}]}])), Ok(false));
        assert_eq!(check(json!([other, {"id":"audio8","params":[{"name":"seed"},{"name":CHUNK_FRAMES}]}])), Ok(true));
        for bad in [json!(null), json!([]), json!([other]), json!([{"id":"audio8"}]),
            json!([{"id":"audio8","params":{}}]), json!([{"id":"audio8","params":[{"name":CHUNK_FRAMES},{}]}]),
            json!([{"id":"audio8","params":[]},{"id":"audio8","params":[]}])] {
            assert!(check(bad).is_err());
        }
        for invalid in ["", "{}", "{", "null"] {
            assert!(supports_chunks(invalid.as_bytes()).is_err());
        }
    }

    #[test]
    fn a_replacement_port_is_probed_again_and_only_legacy_gets_a_wav_request() {
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        let second = TcpListener::bind("127.0.0.1:0").unwrap();
        let config = tempfile::NamedTempFile::new().unwrap();
        let switch = |server: &TcpListener| {
            std::fs::write(config.path(), json!({"port":server.local_addr().unwrap().port()}).to_string()).unwrap();
        };
        switch(&first);
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for (server, params) in [(&first, json!([{"name":CHUNK_FRAMES}])), (&second, json!([]))] {
                    let (mut socket, line, _) = acpp::tests::receive(server);
                    assert!(line.starts_with("GET /v1/models?include_params=true "));
                    let body = json!({"data":[{"id":"audio8","params":params}]}).to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                }
                let (mut socket, line, body) = acpp::tests::receive(&second);
                assert!(line.starts_with("POST /v1/audio/speech "));
                let body: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(body, json!({
                    "model":"audio8", "input":"test", "language":"fr", "reference_text":"ref",
                    "voice_ref":{"type":"path","path":"test.wav"}, "response_format":"wav", "options":{"seed":42}
                }));
                let wav = crate::audio::wavio::encode_wav(&[0.5; TERMINAL_FRAME + 32], 44_100, 1);
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", wav.len()).unwrap();
                socket.write_all(&wav).unwrap();
            });
            let mut live = Vec::new();
            let mut calls = 0;
            let samples = render(44_100, &cancel, &mut |p| live.extend_from_slice(p), |emit| {
                calls += 1;
                let req = SpeechRequest {
                    model: ENGINE.into(), input: "test".into(), voice_ref: Some(VoiceRef::Path("test.wav".into())),
                    reference_text: Some("ref".into()), language: Some("fr".into()),
                    options: Map::from_iter([("seed".into(), json!(42))]), stall: Duration::from_secs(5),
                };
                request(&Model::base(config.path())?, req, &cancel, emit, |req, delta| {
                    assert_eq!(calls, 1);
                    assert_eq!(req.options[CHUNK_FRAMES], 8);
                    assert_eq!(req.options["seed"], 42);
                    assert_eq!(req.language.as_deref(), Some("fr"));
                    assert_eq!(req.reference_text.as_deref(), Some("ref"));
                    assert!(matches!(&req.voice_ref, Some(VoiceRef::Path(p)) if p == Path::new("test.wav")));
                    delta(&[0.1; 8]);
                    switch(&second);
                    Err(AcppError::Io("reset".into()))
                })
            }).unwrap();
            assert_eq!(calls, 2);
            assert_eq!(live, samples);
            assert_eq!(samples.len(), 32);
            assert!(samples.iter().all(|s| (s - 0.5).abs() < 0.001));
        });
    }

    #[test]
    fn a_short_codec_stream_cannot_publish_a_partial_take() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut socket, _, _) = acpp::tests::receive(&listener);
                let body = json!({"data":[{"id":"audio8","params":[{"name":CHUNK_FRAMES}]}]}).to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            });
            let cancel = AtomicBool::new(false);
            let result = render(44_100, &cancel, &mut |_| {}, |emit| {
                let req = SpeechRequest {
                    model: ENGINE.into(), input: "test".into(), voice_ref: Some(VoiceRef::Path("test.wav".into())),
                    reference_text: Some("ref".into()), language: Some("en".into()),
                    options: Map::new(), stall: Duration::from_secs(5),
                };
                request(&base, req, &cancel, emit, |_, delta| {
                    delta(&[0.1; 4096]);
                    Ok(6144)
                })
            });
            assert!(result.unwrap_err().contains("4096/6144"));
        });
    }

    #[test]
    fn codec_holdback_publishes_before_done_and_trims_once_across_delta_boundaries() {
        let cancel = AtomicBool::new(false);
        for (rate, tail) in [(44_100, 2048usize), (22_050, 1024)] {
            for length in [1, tail - 1, tail, tail + 1, tail * 9 + 7] {
                let pcm: Vec<_> = (0..length).map(|i| i as f32 / length as f32).collect();
                let live = std::cell::RefCell::new(Vec::new());
                let saved = render(rate, &cancel, &mut |piece| {
                    assert!(!piece.is_empty());
                    live.borrow_mut().extend_from_slice(piece);
                }, |emit| {
                    let mut received = 0usize;
                    for chunk in pcm.chunks(513) {
                        assert_eq!(emit(chunk), Flow::Continue);
                        received += chunk.len();
                        assert_eq!(*live.borrow(), pcm[..received.saturating_sub(tail)]);
                    }
                    Ok(())
                }).unwrap();
                assert_eq!(saved, pcm[..length.saturating_sub(tail)]);
                assert_eq!(saved, live.into_inner());
            }
        }
    }

    #[test]
    fn no_retry_or_partial_take_after_output_cancellation_or_a_server_refusal() {
        let transport = format!("{}reset", acpp::TRANSPORT_ERROR);
        for (size, error, attempts) in [
            (0, transport.as_str(), ATTEMPTS), (TERMINAL_FRAME + 1, transport.as_str(), 1),
            (0, "invalid model", 1), (0, crate::jobs::CANCELLED, 1),
        ] {
            let mut calls = 0;
            let mut heard = 0;
            let result = render(44_100, &AtomicBool::new(false), &mut |p| heard += p.len(), |emit| {
                calls += 1;
                emit(&vec![0.2; size]);
                Err(error.into())
            });
            assert_eq!(result.unwrap_err(), error);
            assert_eq!(calls, attempts);
            assert_eq!(heard, spoken(size, 44_100));
        }
        let stop = AtomicBool::new(true);
        let cancelled = render(44_100, &stop, &mut |_| panic!(), |_| panic!());
        assert_eq!(cancelled.unwrap_err(), crate::jobs::CANCELLED);
        stop.store(false, Ordering::SeqCst);
        let mut pieces = 0;
        let cancelled = render(44_100, &stop, &mut |_| {
            pieces += 1;
            stop.store(true, Ordering::SeqCst);
        }, |emit| {
            assert_eq!(emit(&[0.4; 4096]), Flow::Stop);
            assert_eq!(emit(&[0.5; 4096]), Flow::Stop);
            Err(transport.clone())
        });
        assert_eq!(cancelled.unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(pieces, 1);
    }

    #[test]
    fn the_gguf_lives_under_the_audio8_folder() {
        let root = Path::new("models_root");
        assert_eq!(dir(root), root.join("audio8"));
        assert_eq!(gguf(root), root.join("audio8").join("Audio8-TTS-Realistic-Air-Q8_0.gguf"));
        assert!(!installed(root), "a bogus path holds no model file");
    }

    #[test]
    fn a_phrase_is_given_without_its_terminal_frame() {
        assert_eq!(spoken(2048 * 10, 44_100), 2048 * 9);
        assert_eq!(spoken(1024 * 10, 22_050), 1024 * 9, "the frame is counted at the rate the server answers in");
        assert_eq!(spoken(1000, 44_100), 0, "less than a frame holds no speech");
    }

    #[test]
    fn the_server_entry_is_the_audio8_tts_family_cloning_at_44k() {
        let m = acpp_server::ModelEntry::audio8_tts(ENGINE, Path::new("x.gguf"));
        assert_eq!(m.id, ENGINE);
        assert_eq!(m.family, "audio8_tts");
        assert_eq!(m.task, "tts", "a reference clones its voice, none speaks the model's own");
        assert_eq!(m.output_rate, Some(44_100), "the neural codec renders 44.1 kHz");
    }

    #[test]
    fn the_catalog_lists_audio8_as_a_reference_cloning_voice() {
        let e = crate::engines::get(ENGINE).expect("audio8 is in the engine catalog");
        assert_eq!(e.name, "Audio8 TTS");
        assert_eq!(e.clone, "ref_text");
        assert!(!e.streaming, "the server answers a phrase whole, its first sound comes with the last");
        assert!(!e.reads.stress, "the model places Russian stress itself");
        assert!(e.ref_text_required, "cloning needs the reference transcript");
        assert!(crate::engines::all().iter().any(|x| x.id == ENGINE), "registered in all()");
    }
}
