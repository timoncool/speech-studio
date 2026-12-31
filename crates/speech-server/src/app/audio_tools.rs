use super::{carry, AppState};
use crate::engines::{acpp, models};
use crate::{setup::FISH_AUDIO_FILE, voices};
use acpp_server::{asset::Build, Mode, ModelEntry, Server, ServerConfig};
use axum::{extract::State, http::StatusCode, response::{IntoResponse, Response}, Json};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use std::time::Duration;
use tokio::sync::oneshot;

pub(crate) mod trial;

const ID: &str = "fish-audio";
const LIMIT: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    requests: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    text: String,
    #[serde(default, deserialize_with = "present")]
    voice: Option<String>,
    #[serde(default, deserialize_with = "present")]
    seed: Option<u32>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn invalid() -> String {
    t!("audio-tools-fish-invalid")
}

fn incomplete() -> String {
    t!("audio-tools-stream-incomplete")
}

fn cuda() -> String {
    t!("audio-tools-fish-cuda")
}

fn request(batch: Batch, repo: &Path, library: &Path) -> Result<Value, String> {
    if !(1..=4).contains(&batch.requests.len()) {
        return Err(invalid());
    }
    let mut requests = Vec::new();
    for item in batch.requests {
        let text = item.text.trim();
        if text.is_empty() || text.contains('\0') || item.text.chars().count() > 1200 {
            return Err(invalid());
        }
        let mut row = json!({"text":text,"options":{"max_tokens":1200}});
        if let Some(seed) = item.seed {
            row["options"]["seed"] = json!(seed);
        }
        if let Some(name) = item.voice {
            let name = voices::check_name(&name).map_err(|_| invalid())?;
            let src = voices::audio_path(library, &name).ok_or_else(invalid)?;
            if !src.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err(invalid());
            }
            let transcript = voices::read_transcript(library, &name)
                .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
                .ok_or_else(|| t!("audio-tools-fish-transcript", name = name.clone()))?;
            let path = acpp::prepared_reference(&acpp::reference_cache(repo), &src).map_err(|_| invalid())?;
            row["voice_ref"] = json!({"type":"path","path":path.to_str().ok_or_else(invalid)?});
            row["options"]["reference_text"] = json!(transcript.trim());
        }
        requests.push(row);
    }
    Ok(json!({"model":ID,"requests":requests}))
}

fn model(root: &Path, selection: &Value) -> Result<ModelEntry, String> {
    let setting = |key: &str, default: &'static str| match selection.get(key) {
        None => Ok(default),
        Some(v) => v.as_str().filter(|s| models::is_selection_value(key, s)).ok_or_else(invalid),
    };
    setting("fish_audio_backend", "auto")?;
    let window = setting("fish_audio_codec_window", "32")?;
    let mut session_options = serde_json::Map::new();
    session_options.insert("fish_audio.codec_window_frames".into(), json!(window));
    if setting("fish_audio_cache", "0")? == "1" {
        let cache = root.join(ID).join("reference-codes");
        session_options.insert("fish_audio.reference_cache_dir".into(), json!(cache.to_str().ok_or_else(invalid)?));
    }
    Ok(ModelEntry {
        id: ID.into(),
        family: "fish_audio".into(),
        path: root.join(FISH_AUDIO_FILE.dest_rel.strip_prefix("models/").expect("Fish model path")),
        task: "tts".into(),
        mode: Mode::Offline,
        load_options: Default::default(),
        session_options,
        default_request_options: Default::default(),
        busy_timeout_ms: None,
        output_rate: None,
    })
}

struct BatchConfig {
    server: ServerConfig,
    build: Build,
    program: Option<Arc<super::component_sessions::Lease>>,
    weights: Option<Arc<super::component_sessions::Lease>>,
}

fn config(repo: &Path, build: Build, mut model: ModelEntry) -> Result<BatchConfig, String> {
    if !matches!(build, Build::Cuda12 | Build::Cuda13) {
        return Err(cuda());
    }
    let mut exe = acpp::exe(repo, build);
    let snapshot = acpp::audio_snapshot(repo)?;
    let root = model.path.parent().and_then(Path::parent).ok_or_else(invalid)?;
    let program = acpp::bind_program(&snapshot, build, &mut exe)?;
    let weights = acpp::selected(&snapshot, ID)?;
    if let Some(lease) = &weights {
        if !program.as_ref().is_some_and(|p| p.is_audio_server(build)) {
            return Err(cuda());
        }
        if !snapshot.belongs_to(repo, root) { return Err(t!("render-model-changed")); }
        let (path, bytes, _) = lease.fish_weights().map_err(|e| e.to_string())?;
        if !path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == bytes) {
            return Err(t!("render-model-changed"));
        }
        model.path = path;
    } else {
        // A loose installation has no generation receipt. Require its original
        // direct pin, including the digest, before handing the file to a child.
        let loose = speech_setup::TransferPlan::addressed(repo, root, speech_setup::manifest(),
            &[(ID, FISH_AUDIO_FILE.dest_rel)]).map_err(|e| e.code.to_owned())?;
        if model.path != root.join(FISH_AUDIO_FILE.dest_rel.strip_prefix("models/").expect("Fish model path"))
            || !matches!(loose.pins(), [pin] if pin.size == FISH_AUDIO_FILE.size && pin.sha256 == FISH_AUDIO_FILE.sha256)
            || !loose.intact(&|| false).map_err(|e| e.code.to_owned())?
        {
            return Err(t!("audio-tools-missing", model = "Fish Audio S2 Pro".to_string()));
        }
    }
    if !exe.is_file() || (std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none()
        && !acpp::missing_beside(repo, build, &exe).is_empty()) {
        return Err(cuda());
    }
    let server = ServerConfig {
        exe,
        backend: build.backend(),
        device: 0,
        threads: std::thread::available_parallelism().map_err(|_| cuda())?.get().min(16) as u32,
        models: vec![model],
        data_dir: repo.join("logs").join(ID).join(build.folder()),
        log: false,
    };
    Ok(BatchConfig { server, build, program, weights })
}

struct Lease {
    cancelled: Arc<AtomicBool>,
    _release: oneshot::Sender<()>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

// The blocking thread owns both the backend mutex and the child until the response is dropped.
async fn acquire<T: Send + 'static>(
    key: &'static str, start: impl FnOnce() -> Result<(T, u16), String> + Send + 'static,
) -> Result<(Lease, u16), String> {
    let (release, released) = oneshot::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let lease = Lease { cancelled: cancelled.clone(), _release: release };
    let (ready, port) = oneshot::channel();
    tokio::task::spawn_blocking(carry(move || {
        let Ok(_guard) = acpp::one_at_a_time_or_cancel(key, &cancelled) else { return };
        let (_server, port) = match start() {
            Ok(pair) => pair,
            Err(message) => {
                let _ = ready.send(Err(message));
                return;
            }
        };
        if ready.send(Ok(port)).is_ok() {
            let _ = released.blocking_recv();
        }
    }));
    Ok((lease, port.await.map_err(|_| incomplete())??))
}

fn server_port(server: &Server) -> Result<u16, String> {
    let bytes = std::fs::read(server.config().config_path()).map_err(|_| incomplete())?;
    let cfg: Value = serde_json::from_slice(&bytes).map_err(|_| incomplete())?;
    cfg["port"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n != 0).ok_or_else(incomplete)
}

async fn stream(batch: BatchConfig, body: Value, tx: &tokio::sync::mpsc::Sender<String>) -> Result<(), String> {
    let (_lease, port) = acquire(acpp::backend_key(batch.server.backend), move || {
        let BatchConfig { server: config, build, program, weights } = batch;
        let server = Server::start(&config, Duration::from_secs(60), &|_| {}).map_err(|_| cuda())?;
        if weights.is_some() {
            crate::components::capabilities::check_voice(server.config(), &config.models[0], build,
                &AtomicBool::new(false))?;
        }
        let port = server_port(&server)?;
        Ok(((server, program, weights), port))
    }).await?;
    let response = post(port, &body).await?;
    forward(response.bytes_stream(), body["requests"].as_array().expect("validated batch").len(), tx).await
}

async fn post(port: u16, body: &Value) -> Result<reqwest::Response, String> {
    // request_local buffers the complete response; a batch must be consumed one event at a time.
    let client = reqwest::Client::builder().no_proxy()
        .redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never())
        .read_timeout(Duration::from_secs(120)).build().map_err(|_| incomplete())?;
    let response = client.post(format!("http://127.0.0.1:{port}/v1/tasks/batch"))
        .header("Accept", "text/event-stream").json(&body).send().await.map_err(|_| incomplete())?;
    if !response.status().is_success() {
        return Err(incomplete());
    }
    Ok(response)
}

async fn forward<E>(
    chunks: impl futures_util::Stream<Item = Result<axum::body::Bytes, E>>,
    count: usize,
    tx: &tokio::sync::mpsc::Sender<String>,
) -> Result<(), String> {
    use futures_util::StreamExt;
    tokio::pin!(chunks);
    let mut parser = Events::new(count);
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| incomplete())?;
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            if let Some(event) = parser.push(part)? {
                let finished = matches!(event, BatchEvent::End);
                let data = match event {
                    BatchEvent::Result(index, audio) => json!({
                        "type":"task.batch.result","index":index,"result":{"audio":STANDARD.encode(audio)}
                    }).to_string(),
                    BatchEvent::End => "[DONE]".to_owned(),
                };
                if finished {
                    tx.send("data: {\"type\":\"task.batch.done\"}\n\n".into()).await.map_err(|_| incomplete())?;
                }
                tx.send(format!("data: {data}\n\n")).await.map_err(|_| incomplete())?;
                if finished {
                    return Ok(());
                }
            }
        }
    }
    Err(incomplete())
}

fn failure(status: StatusCode, message: String) -> Response {
    (status, Json(json!({"error":{"message":message}}))).into_response()
}

pub(super) async fn batch(
    State(state): State<AppState>,
    input: Result<Json<Batch>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(batch)) = input else { return failure(StatusCode::BAD_REQUEST, invalid()) };
    let prepared = tokio::task::spawn_blocking(carry(move || {
        let body = request(batch, &state.repo_root, &state.voices_dir).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let unavailable = |e| (StatusCode::SERVICE_UNAVAILABLE, e);
        let selection = models::try_load_selection(&state.models_root).map_err(|_| unavailable(invalid()))?;
        let model = model(&state.models_root, &selection).map_err(unavailable)?;
        let build = acpp::build_for("gpu").map_err(|_| unavailable(cuda()))?;
        Ok((config(&state.repo_root, build, model).map_err(unavailable)?, body))
    })).await;
    let (config, body) = match prepared {
        Ok(Ok(pair)) => pair,
        Ok(Err((status, message))) => return failure(status, message),
        Err(_) => return failure(StatusCode::INTERNAL_SERVER_ERROR, incomplete()),
    };
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        until_closed(&tx, stream(config, body, &tx)).await;
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    use futures_util::StreamExt;
    let body = axum::body::Body::from_stream(stream.map(Ok::<_, std::convert::Infallible>));
    ([("content-type", "text/event-stream"), ("cache-control", "no-store")], body).into_response()
}

enum BatchEvent {
    Result(usize, Vec<u8>),
    End,
}

struct Events {
    raw: Vec<u8>,
    line: usize,
    seen: Vec<bool>,
    done: bool,
}

impl Events {
    fn new(count: usize) -> Self {
        Self { raw: Vec::new(), line: 0, seen: vec![false; count], done: false }
    }

    fn push(&mut self, part: &[u8]) -> Result<Option<BatchEvent>, String> {
        if part.len() > LIMIT - self.raw.len() {
            return Err(t!("audio-tools-event-too-large"));
        }
        self.raw.extend_from_slice(part);
        if !part.ends_with(b"\n") {
            return Ok(None);
        }
        let blank = matches!(&self.raw[self.line..], b"\n" | b"\r\n");
        self.line = self.raw.len();
        if !blank {
            return Ok(None);
        }
        self.line = 0;
        let mut data = String::new();
        for line in std::str::from_utf8(&self.raw).map_err(|_| incomplete())?.lines() {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" if value.trim() == "error" => return Err(incomplete()),
                "data" => {
                    data.push_str(value);
                    data.push('\n');
                }
                _ => (),
            }
        }
        self.raw.clear();
        if data.pop().is_none() {
            return Ok(None);
        }
        if self.done {
            return (data == "[DONE]").then_some(Some(BatchEvent::End)).ok_or_else(incomplete);
        }
        let event: Value = serde_json::from_str(&data).map_err(|_| incomplete())?;
        if event.get("error").is_some() || event["result"].get("error").is_some() {
            return Err(incomplete());
        }
        for status in [&event, &event["result"]] {
            if status["truncated"] == true || matches!(status["finish_reason"].as_str(), Some("length" | "max_tokens" | "error" | "cancelled")) {
                return Err(incomplete());
            }
        }
        match event["type"].as_str() {
            Some("task.batch.result") => {
                let index = event["index"].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(incomplete)?;
                let seen = self.seen.get_mut(index).ok_or_else(incomplete)?;
                let audio = event["result"]["audio"].as_str().ok_or_else(incomplete)?;
                let audio = STANDARD.decode(audio).map_err(|_| incomplete())?;
                if *seen || !valid_wav(&audio) {
                    return Err(incomplete());
                }
                *seen = true;
                Ok(Some(BatchEvent::Result(index, audio)))
            }
            Some("task.batch.done") if self.seen.iter().all(|seen| *seen) => {
                // Do not publish completion until the upstream terminator arrives.
                self.done = true;
                Ok(None)
            }
            _ => Err(incomplete()),
        }
    }
}

fn valid_wav(bytes: &[u8]) -> bool {
    let word = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]) as u32;
    let number = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE"
        || number(&bytes[4..]) as usize != bytes.len() - 8 {
        return false;
    }
    let mut rest = &bytes[12..];
    let mut frame = 0;
    let mut frames = false;
    while rest.len() >= 8 {
        let size = number(&rest[4..]) as usize;
        let Some(chunk) = rest.get(8..8 + size) else { return false };
        match &rest[..4] {
            b"fmt " => {
                if frame != 0 || size < 16 {
                    return false;
                }
                let mut format = word(chunk);
                let channels = word(&chunk[2..]);
                let rate = number(&chunk[4..]);
                frame = word(&chunk[12..]);
                let bits = word(&chunk[14..]);
                if format == 0xfffe {
                    if size < 40 || word(&chunk[16..]) != 22 || !(1..=bits).contains(&word(&chunk[18..]))
                        || &chunk[28..40] != b"\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71" {
                        return false;
                    }
                    format = number(&chunk[24..]);
                }
                if !matches!((format, bits), (1, 8 | 16 | 24 | 32) | (3, 32 | 64))
                    || rate == 0 || channels == 0 || frame != channels * (bits / 8)
                    || rate.checked_mul(frame) != Some(number(&chunk[8..])) {
                    return false;
                }
            }
            b"data" => {
                if frames || frame == 0 || size == 0 || size % frame as usize != 0 {
                    return false;
                }
                frames = true;
            }
            _ => (),
        }
        let Some(tail) = rest.get(8 + size + size % 2..) else { return false };
        rest = tail;
    }
    frames && rest.is_empty()
}

async fn until_closed(
    tx: &tokio::sync::mpsc::Sender<String>,
    work: impl std::future::Future<Output = Result<(), String>>,
) {
    tokio::select! {
        biased;
        _ = tx.closed() => (),
        result = work => if let Err(message) = result {
            let error = json!({"type":"error","error":{"message":message}});
            let _ = tx.send(format!("data: {error}\n\n")).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use futures_util::stream;

    #[test]
    fn compiled_audio_messages_resolve() {
        for (key, message) in [
            ("audio-tools-fish-invalid", invalid()),
            ("audio-tools-fish-cuda", cuda()),
            ("audio-tools-stream-incomplete", incomplete()),
            ("audio-tools-event-too-large", t!("audio-tools-event-too-large")),
            ("audio-tools-missing", t!("audio-tools-missing", model = "Fish".to_string())),
            ("audio-tools-fish-transcript", t!("audio-tools-fish-transcript", name = "Anna".to_string())),
            ("setup-comp-fish-audio-purpose", t!("setup-comp-fish-audio-purpose")),
            ("setup-comp-voxcpm-purpose", t!("setup-comp-voxcpm-purpose")),
        ] {
            assert!(!message.trim().is_empty());
            assert_ne!(message, key);
        }
    }

    #[test]
    fn validates_batch_and_builds_sidecar_payload() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let prepare = |value| request(serde_json::from_value(value).map_err(|_| invalid())?, root, root);
        let one = json!({"text":" hello ","seed":0});
        assert_eq!(prepare(json!({"requests":[one]})).unwrap(),
            json!({"model":"fish-audio","requests":[{"text":"hello","options":{"seed":0,"max_tokens":1200}}]}));
        assert!(prepare(json!({"requests":vec![json!({"text":"界".repeat(1200),"seed":u32::MAX});4]})).is_ok());
        assert!(prepare(json!({"requests":[] })).is_err());
        assert!(prepare(json!({"requests":vec![one.clone();5]})).is_err());
        assert!(prepare(json!({"requests":[one],"extra":1})).is_err());
        for bad in [
            json!({"text":" "}), json!({"text":"\0"}), json!({"text":"界".repeat(1201)}),
            json!({"text":"x","seed":-1}), json!({"text":"x","seed":4294967296u64}),
            json!({"text":"x","voice":"../outside"}), json!({"text":"x","voice":"unknown"}),
            json!({"text":"x","voice_ref":"path"}), json!({"text":"x","voice":null}),
        ] {
            assert!(prepare(json!({"requests":[one,bad]})).is_err());
        }
        std::fs::write(root.join("Anna.wav"), b"short").unwrap();
        assert_eq!(prepare(json!({"requests":[{"text":"x","voice":"Anna"}]})).unwrap_err(),
            t!("audio-tools-fish-transcript", name = "Anna".to_string()));
    }

    #[test]
    fn fish_is_cuda_only_and_profile_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for build in [Build::Cpu, Build::Vulkan, Build::Metal] {
            let entry = model(root, &json!({})).unwrap();
            assert_eq!(entry.session_options.len(), 1);
            assert_eq!(entry.session_options["fish_audio.codec_window_frames"], "32");
            assert!(config(root, build, entry).is_err());
        }
        let entry = model(root, &json!({"fish_audio_backend":"gpu","fish_audio_codec_window":"64","fish_audio_cache":"1"})).unwrap();
        assert_eq!(entry.path, root.join("fish-audio/fish-audio-s2-pro-q8_0.gguf"));
        let cache = entry.session_options["fish_audio.reference_cache_dir"].as_str().unwrap();
        assert_eq!(Path::new(cache), root.join("fish-audio/reference-codes"));
        assert_eq!(entry.session_options["fish_audio.codec_window_frames"], "64");
        assert!(model(root, &json!({"fish_audio_backend":"cpu"})).is_err());
        assert!(model(root, &json!({"fish_audio_cache":true})).is_err());
        std::fs::write(root.join("active.json"), "{").unwrap();
        assert!(models::try_load_selection(root).is_err());
    }

    const DONE: &str = "data: {\"type\":\"task.batch.done\"}\n\n";
    const END: &str = "data: [DONE]\n\n";

    fn result(index: usize) -> String {
        let audio = STANDARD.encode(crate::audio::wavio::encode_wav(&[0.5], 24000, 1));
        format!("data: {{\"type\":\"task.batch.result\",\"note\":\"音\",\r\ndata: \"index\":{index},\"result\":{{\"audio\":\"{audio}\"}}}}\r\n\r\n")
    }

    async fn output(input: String, count: usize) -> Vec<String> {
        let chunks = stream::iter(input.bytes().map(|b| Ok::<_, ()>(Bytes::from(vec![b]))));
        let (tx, mut rx) = tokio::sync::mpsc::channel(10);
        until_closed(&tx, forward(chunks, count, &tx)).await;
        drop(tx);
        let mut out = Vec::new();
        while let Some(data) = rx.recv().await {
            out.push(data);
        }
        out
    }

    #[tokio::test]
    async fn fragmented_results_preserve_indices_until_both_terminators() {
        let out = output(format!("{}{}{}{DONE}{END}", result(2), result(0), result(1)), 3).await;
        assert_eq!(out.len(), 5);
        for (data, index) in out.iter().zip([2, 0, 1]) {
            assert!(data.contains(&format!("\"index\":{index}")));
            assert!(!data.contains("note"));
        }
        assert_eq!(out[3], DONE);
        assert_eq!(out[4], END);
    }

    #[tokio::test]
    async fn invalid_streams_fail_once_without_success() {
        let r = result(0);
        for bad in [
            String::new(), r.clone(), format!("{r}{DONE}"), format!("{r}{END}"), format!("{DONE}{END}"),
            format!("{r}{r}{DONE}{END}"), format!("{r}{DONE}{DONE}{END}"), format!("{r}{DONE}{r}{END}"),
            result(1), r.replace("\"index\":0", "\"index\":0.5"), r.replace("UklG", "!!!!"),
            r.replace("UklG", "AAAA"), "event: error\ndata: private\n\n".into(),
            "data: {\"type\":\"error\",\"error\":\"private\"}\n\n".into(),
        ] {
            let out = output(bad, 1).await;
            assert_eq!(out.iter().filter(|s| s.contains("\"type\":\"error\"")).count(), 1);
            assert!(out.iter().all(|s| !s.contains("private") && !s.contains("task.batch.done") && !s.contains("[DONE]")));
        }
        assert!(!valid_wav(&crate::audio::wavio::encode_wav(&[], 24000, 1)));
        assert!(Events::new(1).push(&vec![0; LIMIT + 1]).is_err());
    }

    #[tokio::test]
    async fn disconnect_cancels_queue_and_stalled_body() {
        let key = "fish-test-gate";
        let (lease, _) = acquire(key, || Ok(((), 1))).await.unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let started = Arc::new(AtomicBool::new(false));
        let flag = started.clone();
        let waiting = tokio::spawn(async move {
            until_closed(&tx, async move {
                let _held = acquire(key, move || {
                    flag.store(true, Ordering::SeqCst);
                    Ok(((), 1))
                }).await?;
                Ok(())
            }).await;
        });
        tokio::task::yield_now().await;
        drop(rx);
        waiting.await.unwrap();
        drop(lease);

        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let (ready, active) = oneshot::channel();
        let running = tokio::spawn(async move {
            until_closed(&tx, async {
                let _held = acquire(key, || Ok(((), 1))).await?;
                ready.send(()).unwrap();
                forward(stream::pending::<Result<Bytes, ()>>(), 1, &tx).await
            }).await;
        });
        tokio::time::timeout(Duration::from_secs(3), active).await.unwrap().unwrap();
        assert!(acpp::try_one_at_a_time(key).is_none());
        assert!(acpp::try_one_at_a_time("fish-test-other").is_some());
        drop(rx);
        running.await.unwrap();
        let next = acquire(key, || Ok(((), 1)));
        let _held = tokio::time::timeout(Duration::from_secs(3), next).await.unwrap().unwrap();
        assert!(!started.load(Ordering::SeqCst));
    }
}
