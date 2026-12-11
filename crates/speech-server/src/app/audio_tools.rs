use std::{
    convert::Infallible,
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::Duration,
};

use acpp_server::{asset::Build, Mode, ModelEntry};
use axum::{
    extract::{Multipart, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::{io::AsyncWriteExt, sync::mpsc};
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    app::state::AppState,
    engines::{acpp, models},
};

pub(super) const MAX_UPLOAD: usize = 24 * 1024 * 1024;
const MAX_EVENT: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct FishBatch {
    requests: Vec<FishRequest>,
}

#[derive(Deserialize)]
struct FishRequest {
    text: String,
    voice: Option<String>,
    seed: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum DecisionType {
    Noul,
    Choice,
    Score,
}

#[derive(Deserialize)]
struct JevRequest {
    question: String,
    decision_type: DecisionType,
    #[serde(default)]
    criteria: Vec<String>,
    #[serde(default)]
    stream: bool,
}

type ApiResult = Result<Response, (StatusCode, Json<Value>)>;

fn error(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"error": {"message": message.into()}})))
}

fn bad(message: impl Into<String>) -> (StatusCode, Json<Value>) {
    error(StatusCode::BAD_REQUEST, message)
}

fn bounded_text(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= max && !text.contains('\0')
}

impl JevRequest {
    fn options(&self) -> Result<Value, String> {
        if !bounded_text(&self.question, 600) {
            return Err(t!("audio-tools-question-invalid"));
        }
        let max_criteria = if matches!(self.decision_type, DecisionType::Score) {
            10
        } else {
            12
        };
        let name = match self.decision_type {
            DecisionType::Noul if self.criteria.is_empty() => "noul",
            DecisionType::Choice | DecisionType::Score
                if (2..=max_criteria).contains(&self.criteria.len())
                    && self.criteria.iter().all(|v| bounded_text(v, 120))
                    && self
                        .criteria
                        .iter()
                        .map(|v| v.trim())
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        == self.criteria.len() =>
            {
                if matches!(self.decision_type, DecisionType::Choice) {
                    "choice"
                } else {
                    "score"
                }
            }
            _ => {
                return Err(t!(
                    "audio-tools-criteria-invalid",
                    max = max_criteria as i64
                ))
            }
        };
        let mut options = json!({"decision_type": name});
        if !self.criteria.is_empty() {
            options["criteria"] = Value::String(
                json!(self.criteria.iter().map(|v| v.trim()).collect::<Vec<_>>()).to_string(),
            );
        }
        if self.stream {
            options["pad_final_chunk"] = json!(true);
        }
        Ok(options)
    }
}

struct ToolCall {
    build: Build,
    model: ModelEntry,
    endpoint: &'static str,
    body: Value,
    done_type: &'static str,
    recording: Option<tempfile::TempDir>,
}

fn model(
    id: &str,
    family: &str,
    path: PathBuf,
    task: &str,
    mode: Mode,
    options: Map<String, Value>,
) -> ModelEntry {
    ModelEntry {
        id: id.into(),
        family: family.into(),
        path,
        task: task.into(),
        mode,
        load_options: Map::new(),
        session_options: options,
        default_request_options: Map::new(),
        busy_timeout_ms: None,
        output_rate: None,
    }
}

pub(super) async fn fish(State(st): State<AppState>, Json(body): Json<FishBatch>) -> ApiResult {
    if !(1..=4).contains(&body.requests.len())
        || body.requests.iter().any(|r| !bounded_text(&r.text, 1200))
    {
        return Err(bad(t!("audio-tools-fish-invalid")));
    }
    let weights = st.models_root.join(
        crate::setup::FISH_AUDIO_FILE
            .dest_rel
            .trim_start_matches("models/"),
    );
    if !weights.is_file() {
        return Err(error(
            StatusCode::CONFLICT,
            t!("audio-tools-missing", model = "Fish Audio S2 Pro"),
        ));
    }
    let selections = models::load_selection(&st.models_root);
    let build = acpp::build_for(selections["fish_audio_backend"].as_str().unwrap_or("auto"))
        .map_err(bad)?;
    if !matches!(build, Build::Cuda13 | Build::Cuda12) {
        return Err(bad(t!("audio-tools-fish-cuda")));
    }
    let window = selections["fish_audio_codec_window"]
        .as_str()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(32);
    let mut session = Map::from_iter([("fish_audio.codec_window_frames".into(), json!(window))]);
    if selections["fish_audio_cache"].as_str() == Some("1") {
        session.insert(
            "fish_audio.reference_cache_dir".into(),
            json!(st.models_root.join("fish-audio/reference-codes")),
        );
    }
    let voices = st.voices_dir.clone();
    let cache = acpp::reference_cache(&st.repo_root);
    let requests = tokio::task::spawn_blocking(crate::app::carry(move || {
        body.requests
            .into_iter()
            .map(|row| {
                let mut request = json!({"text": row.text.trim(), "options": {"max_tokens": 1200}});
                if let Some(seed) = row.seed {
                    request["options"]["seed"] = json!(seed);
                }
                if let Some(name) = row.voice.filter(|name| !name.is_empty()) {
                    let name = crate::voices::check_name(&name)?;
                    let audio = crate::voices::audio_path(&voices, &name)
                        .ok_or_else(|| t!("voice-missing", name = name.clone()))?;
                    let transcript = crate::voices::read_transcript(&voices, &name)
                        .ok_or_else(|| t!("audio-tools-fish-transcript", name = name.clone()))?;
                    request["voice_ref"] = json!(acpp::prepared_reference(&cache, &audio)?);
                    request["options"]["reference_text"] = json!(transcript);
                }
                Ok::<_, String>(request)
            })
            .collect::<Result<Vec<_>, _>>()
    }))
    .await
    .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
    .map_err(bad)?;
    let call = ToolCall {
        build,
        model: model(
            "fish-audio",
            "fish_audio",
            weights,
            "tts",
            Mode::Offline,
            session,
        ),
        endpoint: "/v1/tasks/batch",
        body: json!({"model":"fish-audio","requests":requests}),
        done_type: "task.batch.done",
        recording: None,
    };
    Ok(run(st, call))
}

pub(super) async fn jev(State(st): State<AppState>, mut form: Multipart) -> ApiResult {
    use crate::engines::audio_jev;
    if !audio_jev::weights(&st.models_root).is_file() {
        return Err(error(StatusCode::CONFLICT, t!("audio-tools-missing", model = "Qwen-Audio-Jev Tiny")));
    }
    let recording = tempfile::Builder::new()
        .prefix("audio-jev-")
        .tempdir()
        .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let source = recording.path().join("input");
    let mut have_audio = false;
    let mut request = None;
    while let Some(mut field) = form
        .next_field()
        .await
        .map_err(|err| bad(err.to_string()))?
    {
        match field.name() {
            Some("audio") if !have_audio => {
                let mut output = tokio::fs::File::create(&source)
                    .await
                    .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
                while let Some(chunk) = field.chunk().await.map_err(|err| bad(err.to_string()))? {
                    output
                        .write_all(&chunk)
                        .await
                        .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
                }
                output
                    .flush()
                    .await
                    .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
                have_audio = true;
            }
            Some("request") if request.is_none() => {
                let bytes = field.bytes().await.map_err(|err| bad(err.to_string()))?;
                if bytes.len() > 16 * 1024 {
                    return Err(bad(t!("audio-tools-form-invalid")));
                }
                request = Some(
                    serde_json::from_slice::<JevRequest>(&bytes)
                        .map_err(|err| bad(err.to_string()))?,
                );
            }
            _ => return Err(bad(t!("audio-tools-form-invalid"))),
        }
    }
    let request = request
        .filter(|_| have_audio)
        .ok_or_else(|| bad(t!("audio-tools-form-invalid")))?;
    let options = request.options().map_err(bad)?;
    let wav = recording.path().join("input-16k.wav");
    let checked_wav = wav.clone();
    tokio::task::spawn_blocking(crate::app::carry(move || {
        let seconds = crate::audio::media::duration(&source)?;
        if !seconds.is_finite() || seconds <= 0.0 || seconds > 60.0 {
            return Err(t!("audio-tools-duration"));
        }
        crate::audio::media::extract_audio(&source, &checked_wav, 16_000, 1)
    }))
    .await
    .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
    .map_err(bad)?;
    let (build, model) = audio_jev::configuration(&st.models_root, request.stream).map_err(bad)?;
    let body = audio_jev::request(&wav, request.question.trim(), options, request.stream);
    Ok(run(
        st,
        ToolCall {
            build,
            model,
            endpoint: if request.stream {
                "/v1/tasks/stream"
            } else {
                "/v1/tasks/run"
            },
            body,
            done_type: "task.stream.done",
            recording: Some(recording),
        },
    ))
}

type Sender = mpsc::Sender<Result<Event, Infallible>>;

fn run(st: AppState, call: ToolCall) -> Response {
    let (events, receiver) = mpsc::channel(8);
    tokio::task::spawn_blocking(crate::app::carry(move || {
        if let Err(message) = run_sidecar(st, call, &events) {
            let _ = events.blocking_send(Ok(Event::default()
                .data(json!({"type":"error","error":{"message":message}}).to_string())));
        }
    }));
    Sse::new(ReceiverStream::new(receiver))
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn run_sidecar(st: AppState, call: ToolCall, events: &Sender) -> Result<(), String> {
    let ToolCall {
        build,
        model,
        endpoint,
        body,
        done_type,
        recording: _recording,
    } = call;
    let cancel = AtomicBool::new(false);
    let _gate = acpp::one_at_a_time_or_cancel(acpp::backend_key(build.backend()), &cancel)?;
    if events.is_closed() {
        return Ok(());
    }
    let server = acpp::start_audio_tool(&st.repo_root, build, model)?;
    let base = acpp::loopback_base(&server)?;
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(480))
        .build()
        .map_err(|err| err.to_string())?;
    let response = client
        .post(format!("{base}{endpoint}"))
        .json(&body)
        .send()
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        let status = response.status();
        let mut message = String::new();
        response
            .take(4096)
            .read_to_string(&mut message)
            .map_err(|err| err.to_string())?;
        return Err(format!("audio.cpp HTTP {status}: {message}"));
    }
    if endpoint == "/v1/tasks/run" {
        let answer = crate::engines::audio_jev::offline_answer(response)?;
        if events
            .blocking_send(Ok(
                Event::default().data(json!({"type":done_type,"result":answer}).to_string())
            ))
            .is_ok()
        {
            let _ = events.blocking_send(Ok(Event::default().data("[DONE]")));
        }
        return Ok(());
    }
    forward_events(BufReader::new(response), done_type, events)
}

fn forward_events(
    mut source: impl BufRead,
    done_type: &str,
    events: &Sender,
) -> Result<(), String> {
    let mut done = false;
    let mut line = String::new();
    while !events.is_closed() {
        line.clear();
        if source
            .by_ref()
            .take(MAX_EVENT)
            .read_line(&mut line)
            .map_err(|err| err.to_string())?
            == 0
        {
            break;
        }
        if line.len() as u64 == MAX_EVENT {
            return Err(t!("audio-tools-event-too-large"));
        }
        let Some(data) = line.trim_end_matches(['\r', '\n']).strip_prefix("data:") else {
            continue;
        };
        let data = data.trim_start();
        if data == "[DONE]" {
            if !done {
                break;
            }
            let _ = events.blocking_send(Ok(Event::default().data(data)));
            return Ok(());
        }
        let event: Value = serde_json::from_str(data).map_err(|err| err.to_string())?;
        let event_type = event["type"].as_str();
        done |= event_type == Some(done_type);
        if events
            .blocking_send(Ok(Event::default().data(data)))
            .is_err()
            || event_type == Some("error")
        {
            return Ok(());
        }
    }
    if events.is_closed() {
        Ok(())
    } else {
        Err(t!("audio-tools-stream-incomplete"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jev_rejects_duplicate_labels_and_scores_beyond_the_native_head() {
        let mut request = JevRequest {
            question: "How clear is the audio?".into(),
            decision_type: DecisionType::Score,
            criteria: (0..10).map(|n| format!("level {n}")).collect(),
            stream: true,
        };
        let options = request.options().unwrap();
        assert_eq!(options["decision_type"], "score");
        assert_eq!(options["pad_final_chunk"], true);
        assert_eq!(
            serde_json::from_str::<Vec<String>>(options["criteria"].as_str().unwrap()).unwrap(),
            request.criteria
        );
        request.criteria.push("level 10".into());
        assert!(request.options().is_err());
        request.criteria = vec!["same".into(), " same ".into()];
        assert!(request.options().is_err());
    }

    #[test]
    fn the_stream_needs_the_model_completion_before_the_sse_terminator() {
        let (events, mut receiver) = mpsc::channel(8);
        let source =
            b"data: {\"type\":\"task.batch.result\",\"index\":2}\r\n\r\ndata: [DONE]\r\n\r\n";
        assert!(forward_events(source.as_slice(), "task.batch.done", &events).is_err());
        assert!(receiver.try_recv().is_ok());
        assert!(receiver.try_recv().is_err());

        let source = b"data: {\"type\":\"task.batch.done\"}\n\ndata: [DONE]\n\n";
        assert!(forward_events(source.as_slice(), "task.batch.done", &events).is_ok());
        assert!(receiver.try_recv().is_ok());
        assert!(receiver.try_recv().is_ok());
    }

    #[test]
    fn optional_audio_tools_have_independent_validated_settings() {
        assert!(models::is_selection_key("fish_audio_codec_window"));
        assert!(models::is_selection_value("fish_audio_codec_window", "32"));
        assert!(!models::is_selection_value("fish_audio_codec_window", "1"));
        assert!(!models::is_selection_value("fish_audio_backend", "cpu"));
        assert!(models::is_selection_value("audio_jev_backend", "cpu"));
        assert!(!models::is_selection_value("audio_jev_context", "9000"));
    }
}
