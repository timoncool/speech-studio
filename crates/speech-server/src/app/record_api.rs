pub(super) mod dictation;

use super::{
    enqueue_error,
    files::serve_file_range,
    setup_api::{internal_error, join_failure},
};
use crate::{app, jobs, voices as voice_library, AppState};
use crate::app::tools;
use crate::engines::models;
use crate::speech::talk as say_api;
use crate::voices::{http as voice_api, record};
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::Json;
use serde_json::json;
use serde_json::Value;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

/// Безопасное имя голоса: только буквы/цифры/пробел/дефис/подчёркивание (без разделителей путей).
/// GET /record/devices — список микрофонов.
pub(super) async fn record_devices() -> Json<Value> {
    Json(json!({ "devices": tokio::task::spawn_blocking(record::input_devices).await.unwrap_or_default() }))
}

/// GET /record/level — текущий пик 0..1 (метр уровня).
pub(super) async fn record_level() -> Json<Value> {
    Json(json!({ "level": record::level() }))
}

/// Where a microphone test is recorded: one file, each test replaces the last.
pub(super) fn mic_test_path(workspace: &Path) -> PathBuf {
    workspace.join(".mic-test.wav")
}

/// POST /record/test {device?} — a microphone test, as call apps have one: records until /record/test/stop while
/// /record/level shows how loud it hears; the recording is then played back to the person.
pub(super) async fn record_test(State(st): State<AppState>, headers: HeaderMap, body: Option<Json<Value>>) -> Response {
    if tools::by_agent(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "mic_only_person", "detail": t!("mic-only-person") })),
        )
            .into_response();
    }
    let device = body
        .as_ref()
        .and_then(|Json(v)| v.get("device"))
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty())
        .map(str::to_string);
    let path = mic_test_path(&st.workspace);
    match tokio::task::spawn_blocking(move || record::start_test(&path, device)).await {
        Ok(Ok(())) => {
            say_api::guard_mic(st.workspace.clone());
            Json(json!({ "testing": true })).into_response()
        }
        Ok(Err(e)) => (StatusCode::CONFLICT, Json(json!({ "error": "record_busy", "detail": e }))).into_response(),
        Err(e) => join_failure(e),
    }
}

/// POST /record/test/stop — ends the microphone test: how long it heard and how loud at most; the file to play back.
pub(super) async fn record_test_stop(State(st): State<AppState>) -> Response {
    let test = mic_test_path(&st.workspace);
    let path = match tokio::task::spawn_blocking(move || record::stop_only(&test)).await {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return (StatusCode::CONFLICT, Json(json!({ "error": "not_a_test", "detail": e }))).into_response(),
        Err(e) => return join_failure(e),
    };
    let (seconds, peak) = match hound::WavReader::open(&path) {
        Ok(mut r) => {
            let spec = r.spec();
            let samples: Vec<f32> = r
                .samples::<i16>()
                .filter_map(Result::ok)
                .map(|s| s as f32 / i16::MAX as f32)
                .collect();
            let seconds = samples.len() as f64 / (spec.sample_rate as f64 * spec.channels as f64);
            (seconds, samples.iter().fold(0.0f32, |m, s| m.max(s.abs())))
        }
        Err(e) => return internal_error(format!("{}: {e}", path.display())),
    };
    Json(json!({ "path": path.display().to_string(), "seconds": (seconds * 100.0).round() / 100.0, "peak": (peak * 1000.0).round() / 1000.0 })).into_response()
}

/// GET /record/test/audio — the last microphone test's recording.
pub(super) async fn record_test_audio(State(st): State<AppState>, req: axum::http::Request<axum::body::Body>) -> Response {
    let path = mic_test_path(&st.workspace);
    if !path.is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no_file", "detail": t!("record-test-none") })),
        )
            .into_response();
    }
    serve_file_range(&path, req, None).await
}

/// POST /record/start {name, device?} — имя предварительное до публикации, session_id отличает повторные записи.
pub(super) async fn record_start(State(st): State<AppState>, headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
    if tools::by_agent(&headers) {
        return Json(json!({ "ok": false, "error": t!("mic-only-person") }));
    }
    let base = voice_library::sanitize(body.get("name").and_then(|v| v.as_str()).unwrap_or(""));
    let base = if base.is_empty() { t!("voice-default-name") } else { base };
    let device = body.get("device").and_then(|v| v.as_str()).map(|s| s.to_string());
    if let Err(e) = std::fs::create_dir_all(&st.voices_dir) {
        return Json(json!({ "ok": false, "error": format!("{}: {e}", st.voices_dir.display()) }));
    }
    let name = voice_library::free_name(&st.voices_dir, &base);
    let dir = st.voices_dir.clone();
    let actor = app::current_actor();
    let requested = name.clone();
    match tokio::task::spawn_blocking(move || record::start_library(&dir, requested, actor, device)).await {
        Ok(Ok(session_id)) => {
            say_api::guard_mic(st.workspace.clone());
            Json(json!({ "ok": true, "name": name, "session_id": session_id }))
        }
        Ok(Err(e)) => Json(json!({ "ok": false, "error": e })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

/// POST /record/stop {session_id?, clean?, transcribe?} — остановить запись: голос получает карточку (свой голос, с
/// микрофона) и задачу очистки и транскрипта рефа. Ответ — имя, задача и библиотека.
pub(super) async fn record_stop(State(st): State<AppState>, body: Option<Json<Value>>) -> Response {
    let paths = voice_library::VoicePaths {
        repo_root: st.repo_root.clone(),
        models_root: st.models_root.clone(),
        voices_dir: st.voices_dir.clone(),
    };
    let actor = app::current_actor();
    let dir = paths.voices_dir.clone();
    let requested = body.as_ref().and_then(|Json(v)| v.get("session_id"));
    let session = requested.map(|id| id.as_str().ok_or_else(|| t!("record-test-other"))).transpose()
        .and_then(|id| record::library_session(&dir, &actor, id));
    match tokio::task::spawn_blocking(move || {
        let id = session?;
        record::stop_library(&dir, &actor, &id).map(Arc::new)
    }).await {
        Ok(stopped) => record_stop_response(paths, &st.jobs, body, stopped).await,
        Err(e) => join_failure(e),
    }
}

async fn record_stop_response(
    paths: voice_library::VoicePaths, queue: &jobs::JobQueue, body: Option<Json<Value>>, stopped: Result<Arc<record::LibraryTake>, String>,
) -> Response {
    let take = match stopped {
        Ok(take) => take,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": "record_failed", "detail": e }))).into_response(),
    };
    let body = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let clean = body.get("clean").and_then(Value::as_bool).unwrap_or_else(|| models::voice_clean_default(&paths.models_root));
    let transcribe = body.get("transcribe").and_then(Value::as_bool).unwrap_or(true);
    let dir = paths.voices_dir.clone();
    finish_recording(&dir, take, clean, transcribe, record::level_saved, |kind, name, then_transcribe| {
        voice_api::enqueue(paths, queue, kind, name, then_transcribe)
    }).await
}

async fn finish_recording<F: std::future::Future<Output = Response>>(
    dir: &Path, take: Arc<record::LibraryTake>, clean: bool, transcribe: bool,
    level: impl FnOnce(&Path, &str, &str) -> Result<String, String> + Send + 'static,
    enqueue: impl FnOnce(jobs::JobKind, String, bool) -> F,
) -> Response {
    let name = take.name.clone();
    let path = dir.join(format!("{name}.wav"));
    let folder = dir.to_owned();
    let saved = match tokio::task::spawn_blocking(move || take.save(&folder)).await {
        Ok(Ok(Some(revision))) => revision,
        Ok(Ok(None)) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "record_silent", "detail": t!("record-silent") }))).into_response();
        }
        Ok(Err(e)) => return internal_error(e),
        Err(e) => return join_failure(e),
    };
    let name = name.as_str();
    let path = path.as_path();
    let (folder, recorded) = (dir.to_owned(), name.to_owned());
    let expected = saved.clone();
    let level_result = tokio::task::spawn_blocking(move || level(&folder, &recorded, &expected)).await
        .unwrap_or_else(|e| Err(e.to_string()));
    let revision = level_result.as_ref().unwrap_or(&saved);
    let level_problem = level_result.as_ref().err().map(|error| {
        tracing::warn!("record: {name} is kept as recorded, not levelled: {error}");
        let reason = if *error == t!("media-loudnorm-silent") {
            error.clone()
        } else if error == "voice_source_changed" {
            t!("voice-source-changed")
        } else {
            "LUFS".to_owned()
        };
        t!("record-not-levelled", error = reason)
    });
    // The microphone writes PCM16, but a levelled reference is a float WAV.
    let check_audio = || -> Result<(), String> {
        if voice_library::audio_path(dir, name).as_deref() != Some(path) {
            return Err(t!("voice-missing", name = name.to_owned()));
        }
        let (samples, rate) = crate::audio::wavio::read_mono_f32_head(path, 1)?;
        if rate == 0 || !samples.first().is_some_and(|sample| sample.is_finite()) {
            return Err(t!("voice-bad-audio", name = name.to_owned()));
        }
        Ok(())
    };
    let (job_id, processing_problem) = if clean || transcribe {
        if let Err(e) = check_audio() {
            return internal_error(e);
        }
        let kind = if clean { jobs::JobKind::VoiceClean } else { jobs::JobKind::VoiceTranscript };
        // enqueue captures its own revision; keep the bundle stable until it has done so.
        match record::pin_saved(dir, name, revision) {
            Ok(_pin) => {
                let response = enqueue(kind, name.to_owned(), clean && transcribe).await;
                match processing_job(kind, response).await {
                    Ok(id) => (Some(id), None),
                    Err(problem) => (None, Some(problem)),
                }
            }
            Err(error) => {
                tracing::warn!("record: {name} cannot pin saved revision: {error}");
                (None, Some(t!("voice-source-changed")))
            }
        }
    } else {
        (None, None)
    };
    let mut out = voice_api::listing(dir);
    if let Err(e) = check_audio() {
        return internal_error(e);
    }
    out["name"] = json!(name);
    out["job_id"] = json!(job_id);
    out["level_problem"] = json!(level_problem);
    out["processing_problem"] = json!(processing_problem);
    Json(out).into_response()
}

async fn processing_job(kind: jobs::JobKind, response: Response) -> Result<String, String> {
    let status = response.status();
    let problem = || {
        tracing::warn!("record: {kind:?} returned {status} without a confirmed job");
        if status.is_success() {
            format!("{}: job_id — {}", kind.as_str(), t!("line-missing"))
        } else {
            t!("setup-http-status", url = kind.as_str().to_owned(), status = status.as_u16().to_string())
        }
    };
    if !status.is_success() && status != StatusCode::CONFLICT {
        return Err(problem());
    }
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 16).await.map_err(|_| problem())?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| problem())?;
    // A conflict may name the existing job, never the job requested for this take.
    if status == StatusCode::CONFLICT {
        return Err(match body["error"].as_str() {
            Some("clean_missing") => t!("voice-clean-missing"),
            Some("voice_source_changed") => t!("voice-source-changed"),
            _ => problem(),
        });
    }
    body["job_id"].as_str()
        .filter(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .map(str::to_owned)
        .ok_or_else(problem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::wavio;
    use jobs::JobKind::{VoiceClean, VoiceTranscript};
    use std::fs;

    fn paths(dir: &Path) -> voice_library::VoicePaths {
        voice_library::VoicePaths {
            voices_dir: dir.to_owned(), repo_root: dir.to_owned(), models_root: dir.join("models"),
        }
    }

    fn recording(dir: &Path) -> (Arc<record::LibraryTake>, PathBuf, Vec<u8>) {
        let take = Arc::new(record::LibraryTake::new(dir, "Anna".into(), "window:test".into()).unwrap());
        let path = dir.join("Anna.wav");
        let samples: Vec<_> = (0..16000).map(|i| 0.2 * (i as f32 * 0.1).sin()).collect();
        let wav = wavio::encode_wav(&samples, 16000, 1);
        fs::write(take.path(), &wav).unwrap();
        (take, path, wav)
    }

    async fn response_json(response: Response, status: StatusCode) -> Value {
        assert_eq!(response.status(), status);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn assert_saved(dir: &Path, body: &Value) {
        assert_eq!(body["name"], "Anna");
        assert_eq!(body["broken"], json!([]));
        assert_eq!(body["voices"], voice_api::listing(dir)["voices"]);
        let voice = &body["voices"][0];
        assert_eq!(voice["name"], "Anna");
        assert_eq!(voice["card"]["source"], "mic");
        assert_eq!(voice["card"]["consent"], "own");
        for key in ["revision", "audio_revision"] {
            let digest = voice[key].as_str().unwrap();
            assert_eq!(digest.len(), 64);
            assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
        for key in ["level_problem", "processing_problem", "job_id"] {
            let field = body.get(key).unwrap();
            assert!(field.is_null() || field.as_str().is_some_and(|text| !text.trim().is_empty()));
        }
    }

    #[tokio::test]
    async fn record_stop_announces_once_through_track() {
        use axum::{body::Body, http::Request, routing::post, Router};
        use tokio::sync::broadcast::error::TryRecvError;
        use tower::ServiceExt;

        for (case, clean) in [("saved", false), ("saved", true), ("device", false), ("silent", true), ("occupied", true)] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let queue = jobs::JobQueue::new();
            let fixture = (case != "device").then(|| recording(dir));
            if case == "silent" {
                fs::write(fixture.as_ref().unwrap().0.path(), wavio::encode_wav(&[0.0; 80], 16000, 1)).unwrap();
            } else if case == "occupied" {
                fs::write(dir.join("Anna.wav"), b"other audio").unwrap();
                fs::write(dir.join("Anna.json"), b"{}").unwrap();
            }
            let stopped = fixture.as_ref().map(|(take, _, _)| take.clone()).ok_or_else(|| "device stopped".to_owned());
            let root = dir.to_owned();
            let jobs = queue.clone();
            let router = Router::new()
                .route("/record/stop", post(move |body: Option<Json<Value>>| {
                    let paths = paths(&root);
                    let queue = jobs.clone();
                    async move { record_stop_response(paths, &queue, body, stopped).await }
                }))
                .layer(axum::middleware::from_fn(crate::app::tools::track));
            let mark = uuid::Uuid::new_v4().to_string();
            let actor = format!("window:{mark}");
            let request = Request::post("/record/stop")
                .header("x-speech-window", mark)
                .header("content-type", "application/json")
                .body(Body::from(json!({"clean":clean, "transcribe":false}).to_string())).unwrap();
            let mut events = app::events::subscribe();
            let response = router.oneshot(request).await.unwrap();
            let mut changes = Vec::new();
            loop {
                match events.try_recv() {
                    Ok(message) => {
                        let event: Value = serde_json::from_str(&message).unwrap();
                        if event["changed"] == "voices" && (event["by"].is_null() || event["by"] == actor) {
                            changes.push(event);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(error) => panic!("{error}"),
                }
            }
            assert!(queue.list(None).await.is_empty());
            if case == "silent" {
                assert!(changes.is_empty());
                assert_eq!(response_json(response, StatusCode::BAD_REQUEST).await["error"], "record_silent");
                assert!(!dir.join("Anna.wav").exists());
                assert!(!dir.join("Anna.json").exists());
            } else if case == "occupied" {
                assert!(changes.is_empty());
                assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
                assert_eq!(fs::read(dir.join("Anna.wav")).unwrap(), b"other audio");
                assert_eq!(fs::read(dir.join("Anna.json")).unwrap(), b"{}");
            } else if let Some((_, path, wav)) = fixture {
                assert_eq!(changes, [json!({"changed":"voices", "by":actor, "pid":null})]);
                let body = response_json(response, StatusCode::OK).await;
                assert_saved(dir, &body);
                assert_eq!(body["job_id"], Value::Null);
                assert_eq!(body["processing_problem"], json!(clean.then(|| t!("voice-clean-missing"))));
                let original = if body["level_problem"].is_null() { dir.join(".originals/Anna.wav") } else { path };
                assert_eq!(fs::read(original).unwrap(), wav);
            } else {
                assert!(changes.is_empty());
                assert_eq!(response_json(response, StatusCode::BAD_REQUEST).await,
                    json!({"error":"record_failed", "detail":"device stopped"}));
                assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
            }
        }
    }

    #[test]
    fn stop_waits_for_one_writer_and_cannot_claim_a_successor_or_other_capture() {
        use std::sync::mpsc::TryRecvError;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let actor = "window:first";
        for test in [true, false] {
            let slot = record::FakeRecorder::default();
            let (id, stop, _done) = slot.install(None, test);
            assert!(slot.finish(dir, actor, &id).is_err());
            assert_eq!(stop.try_recv(), Err(TryRecvError::Empty));
        }
        let slot = record::FakeRecorder::default();
        let fresh = || record::LibraryTake::new(dir, "Anna".into(), actor.into()).unwrap();
        let take = fresh();
        let input = take.path();
        let (id, stop, done) = slot.install(Some(take), false);
        assert!(slot.finish(dir, "window:other", &id).is_err());
        assert_eq!(stop.try_recv(), Err(TryRecvError::Empty));
        let old = std::thread::scope(|scope| {
            let first = scope.spawn(|| slot.finish(dir, actor, &id));
            stop.recv().unwrap();
            let duplicate = scope.spawn(|| slot.finish(dir, actor, &id));
            let waiting = !first.is_finished();
            fs::write(&input, wavio::encode_wav(&[0.1; 80], 16000, 1)).unwrap();
            done.send(Ok(())).unwrap();
            assert!(waiting);
            assert!(duplicate.join().unwrap().is_err());
            first.join().unwrap().unwrap()
        });
        assert!(voice_library::list(dir).0.is_empty());
        let next = fresh();
        let next_path = next.path();
        let (new_id, stop, done) = slot.install(Some(next), false);
        assert_ne!(new_id, id);
        assert!(slot.finish(dir, actor, &id).is_err());
        assert_eq!(stop.try_recv(), Err(TryRecvError::Empty));
        let manual = wavio::encode_wav(&[0.3; 80], 16000, 1);
        fs::write(next_path, &manual).unwrap();
        done.send(Ok(())).unwrap();
        let new_take = slot.finish(dir, actor, &new_id).unwrap();
        stop.recv().unwrap();
        assert!(new_take.save(dir).unwrap().is_some());
        let card = fs::read(dir.join("Anna.json")).unwrap();
        assert!(old.save(dir).is_err());
        assert_eq!(fs::read(dir.join("Anna.wav")).unwrap(), manual);
        assert_eq!(fs::read(dir.join("Anna.json")).unwrap(), card);
    }

    #[tokio::test]
    async fn failed_finalize_and_corrupt_tail_never_publish_or_queue() {
        for damage in ["finalize", "tail", "empty"] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let queue = jobs::JobQueue::new();
            let slot = record::FakeRecorder::default();
            let take = record::LibraryTake::new(dir, "Anna".into(), "window:test".into()).unwrap();
            let path = take.path();
            let mut bytes = wavio::encode_wav(&[0.3; 80], 16000, 1);
            if damage == "tail" {
                bytes.truncate(bytes.len() - 2);
            } else if damage == "empty" {
                bytes = wavio::encode_wav(&[], 16000, 1);
            }
            fs::write(&path, bytes).unwrap();
            let (id, stop, done) = slot.install(Some(take), false);
            done.send(if damage == "finalize" { Err("writer failed".into()) } else { Ok(()) }).unwrap();
            let stopped = slot.finish(dir, "window:test", &id).map(Arc::new);
            stop.recv().unwrap();
            let response = record_stop_response(paths(dir), &queue, Some(Json(json!({"clean":true}))), stopped).await;
            if damage == "finalize" {
                assert_eq!(response_json(response, StatusCode::BAD_REQUEST).await,
                    json!({"error":"record_failed", "detail":"writer failed"}));
            } else {
                assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            }
            assert!(!path.exists());
            assert!(!dir.join("Anna.wav").exists());
            assert!(!dir.join("Anna.json").exists());
            assert!(queue.list(None).await.is_empty());
        }
    }

    #[tokio::test]
    async fn late_level_cannot_process_a_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (take, path, _) = recording(dir);
        let replacement = wavio::encode_wav(&[0.4; 80], 16000, 1);
        let manual = replacement.clone();
        let response = finish_recording(dir, take, true, true, move |dir, name, expected| {
            fs::write(dir.join("Anna.wav"), manual).unwrap();
            record::level_saved(dir, name, expected)
        }, |_, _, _| async { panic!("job for a different revision") }).await;
        let body = response_json(response, StatusCode::OK).await;
        assert_saved(dir, &body);
        assert_eq!(body["job_id"], Value::Null);
        assert!(body["level_problem"].is_string());
        assert_eq!(body["processing_problem"], t!("voice-source-changed"));
        assert_eq!(fs::read(path).unwrap(), replacement);
    }

    #[tokio::test]
    async fn only_requested_processing_starts_and_only_its_id_is_returned() {
        for (clean, transcribe) in [(false, false), (false, true), (true, false), (true, true)] {
            let tmp = tempfile::tempdir().unwrap();
            let (take, path, wav) = recording(tmp.path());
            let mut calls = Vec::new();
            let response = finish_recording(tmp.path(), take, clean, transcribe, |_, _, rev| Ok(rev.to_owned()),
                |kind, name, then_transcribe| {
                    calls.push((kind, name, then_transcribe));
                    async { Json(json!({"job_id":"abc012345def"})).into_response() }
                }).await;
            let body = response_json(response, StatusCode::OK).await;
            assert_saved(tmp.path(), &body);
            assert_eq!(fs::read(path).unwrap(), wav);
            assert_eq!(body["level_problem"], Value::Null);
            assert_eq!(body["processing_problem"], Value::Null);
            if clean || transcribe {
                assert_eq!(calls, [(if clean { VoiceClean } else { VoiceTranscript }, "Anna".into(), clean && transcribe)]);
                assert_eq!(body["job_id"], "abc012345def");
            } else {
                assert!(calls.is_empty());
                assert_eq!(body["job_id"], Value::Null);
            }
        }
    }

    #[tokio::test]
    async fn level_and_clean_failures_keep_both_warnings_without_starting_asr() {
        let tmp = tempfile::tempdir().unwrap();
        let (take, path, wav) = recording(tmp.path());
        let mut calls = Vec::new();
        let response = finish_recording(tmp.path(), take, true, true, |_, _, _| Err(t!("media-loudnorm-silent")),
            |kind, name, then_transcribe| {
                calls.push((kind, name, then_transcribe));
                async { (StatusCode::CONFLICT, Json(json!({"error":"clean_missing", "detail":"private"}))).into_response() }
            }).await;
        let body = response_json(response, StatusCode::OK).await;
        assert_saved(tmp.path(), &body);
        assert_eq!(calls, [(VoiceClean, "Anna".into(), true)]);
        assert_eq!(body["level_problem"], t!("record-not-levelled", error = t!("media-loudnorm-silent")));
        assert_eq!(body["processing_problem"], t!("voice-clean-missing"));
        assert_eq!(body["job_id"], Value::Null);
        assert_eq!(fs::read(path).unwrap(), wav);
    }

    #[tokio::test]
    async fn level_join_failure_keeps_the_take_and_allows_asr() {
        let tmp = tempfile::tempdir().unwrap();
        let (take, path, wav) = recording(tmp.path());
        let response = finish_recording(tmp.path(), take, false, true, |_, _, _| panic!("private panic"),
            |kind, _, then_transcribe| async move {
                assert_eq!((kind, then_transcribe), (VoiceTranscript, false));
                Json(json!({"job_id":"abc012345def"})).into_response()
            }).await;
        let body = response_json(response, StatusCode::OK).await;
        assert_saved(tmp.path(), &body);
        assert!(body["level_problem"].is_string());
        assert!(!body.to_string().contains("private"));
        assert_eq!(body["processing_problem"], Value::Null);
        assert_eq!(body["job_id"], "abc012345def");
        assert_eq!(fs::read(path).unwrap(), wav);
    }

    #[tokio::test]
    async fn refused_or_unconfirmed_asr_never_exposes_a_foreign_job_or_internal_error() {
        let conflict = jobs::EnqueueError::Conflict { job_id: "abc012345def".into(), kind: VoiceClean };
        let store = jobs::EnqueueError::Store(r"C:\private\job.json".into());
        let mut replies = vec![
            enqueue_error(conflict), enqueue_error(store), "private".into_response(), Json(json!({})).into_response(),
            "x".repeat(65537).into_response(),
        ];
        for id in [json!(null), json!(123), json!(""), json!("01234567890"), json!("0123456789012"),
                   json!("0123456789AF"), json!("0123456789ag")] {
            replies.push(Json(json!({"job_id":id})).into_response());
        }
        for reply in replies {
            let tmp = tempfile::tempdir().unwrap();
            let (take, path, wav) = recording(tmp.path());
            let mut calls = 0;
            let response = finish_recording(tmp.path(), take, false, true, |_, _, rev| Ok(rev.to_owned()),
                |kind, name, then_transcribe| {
                    calls += 1;
                    assert_eq!((kind, name.as_str(), then_transcribe), (VoiceTranscript, "Anna", false));
                    std::future::ready(reply)
                }).await;
            let body = response_json(response, StatusCode::OK).await;
            assert_saved(tmp.path(), &body);
            assert_eq!(calls, 1);
            assert_eq!(fs::read(path).unwrap(), wav);
            assert_eq!(body["job_id"], Value::Null);
            assert_eq!(body["level_problem"], Value::Null);
            assert!(body["processing_problem"].is_string());
            for secret in ["abc012345def", "private", "job.json"] {
                assert!(!body.to_string().contains(secret));
            }
        }
    }

    #[tokio::test]
    async fn revision_failure_during_enqueue_is_not_a_job_or_a_lost_take() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (take, path, wav) = recording(dir);
        let queue = jobs::JobQueue::new();
        let mut calls = 0;
        let response = finish_recording(dir, take, true, false, |_, _, rev| Ok(rev.to_owned()),
            |kind, name, then_transcribe| {
                calls += 1;
                let queue = &queue;
                async move {
                    let words = dir.join("Anna.words.json");
                    fs::create_dir(&words).unwrap();
                    let reply = voice_api::enqueue(paths(dir), queue, kind, name, then_transcribe).await;
                    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
                    fs::remove_dir(words).unwrap();
                    reply
                }
            }).await;
        let body = response_json(response, StatusCode::OK).await;
        assert_saved(dir, &body);
        assert_eq!(calls, 1);
        assert!(queue.list(None).await.is_empty());
        assert_eq!(body["job_id"], Value::Null);
        assert!(body["processing_problem"].is_string());
        assert!(!body.to_string().contains("words.json"));
        assert_eq!(fs::read(path).unwrap(), wav);
    }

    #[tokio::test]
    async fn absent_invalid_silent_or_unregistered_takes_never_start_processing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for case in ["missing", "invalid", "silent", "card"] {
            let take = Arc::new(record::LibraryTake::new(dir, "Anna".into(), "window:test".into()).unwrap());
            let path = take.path();
            match case {
                "missing" => assert!(!path.exists()),
                "invalid" => fs::write(&path, b"broken").unwrap(),
                "silent" => fs::write(&path, wavio::encode_wav(&[0.0; 800], 16000, 1)).unwrap(),
                "card" => {
                    fs::write(&path, wavio::encode_wav(&[0.2; 800], 16000, 1)).unwrap();
                    fs::create_dir(dir.join("Anna.json")).unwrap();
                }
                _ => unreachable!(),
            }
            let response = finish_recording(dir, take, true, true, |_, _, _| panic!("unexpected level"),
                |_, _, _| async { panic!("unexpected job") }).await;
            assert!(!dir.join("Anna.wav").exists());
            assert!(!dir.join("Anna.json").is_file());
            if case == "silent" {
                assert_eq!(response_json(response, StatusCode::BAD_REQUEST).await["error"], "record_silent");
                assert!(!path.exists());
            } else {
                assert_eq!(response_json(response, StatusCode::INTERNAL_SERVER_ERROR).await["code"], "internal");
            }
        }
    }

    #[tokio::test]
    async fn lost_audio_during_optional_processing_is_a_hard_failure() {
        for stage in ["level", "enqueue", "truncated"] {
            let tmp = tempfile::tempdir().unwrap();
            let (take, path, _) = recording(tmp.path());
            let mut calls = 0;
            let response = finish_recording(tmp.path(), take, false, true, move |dir, _, rev| {
                if stage == "level" {
                    fs::remove_file(dir.join("Anna.wav")).unwrap();
                    return Err("lost".into());
                }
                Ok(rev.to_owned())
            }, |_, _, _| {
                calls += 1;
                if stage == "truncated" {
                    fs::write(&path, []).unwrap();
                } else {
                    fs::remove_file(&path).unwrap();
                }
                async { StatusCode::NOT_FOUND.into_response() }
            }).await;
            assert_eq!(calls, usize::from(stage != "level"));
            assert_eq!(response_json(response, StatusCode::INTERNAL_SERVER_ERROR).await["code"], "internal");
        }
    }
}

/// A voice's card from its catalogue entry: everything the dataset gives; `over` — over what the card says (a fresh
/// download), else only what the card leaves empty (a voice taken before its card kept the catalogue's data).
fn fill_card(card: &mut voice_library::VoiceCard, e: &Value, over: bool) {
    let text = |k: &str| e[k].as_str().map(str::trim).filter(|s| !s.is_empty());
    let set = |field: &mut String, value: Option<String>| {
        if let Some(v) = value.filter(|_| over || field.is_empty()) {
            *field = v;
        }
    };
    set(&mut card.gender, text("gender").map(str::to_string));
    set(&mut card.lang, text("language").map(str::to_ascii_lowercase));
    set(&mut card.age, text("age_group").filter(|a| *a == "child" || *a == "adult").map(str::to_string));
    set(&mut card.display, text("displayName").filter(|d| Some(*d) != e["name"].as_str()).map(str::to_string));
    set(&mut card.description, text("description").map(str::to_string));
    if over || card.birth_year.is_none() {
        card.birth_year = e["birth_year"].as_u64().and_then(|y| u32::try_from(y).ok());
    }
    if over || card.duration_s.is_none() {
        card.duration_s = e["duration_s"].as_f64().filter(|d| *d > 0.0);
    }
}

#[cfg(test)]
mod card_tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_download_takes_the_catalogue_and_a_backfill_keeps_what_the_card_says() {
        let e = json!({ "name": "RU_Female_volkova_anna", "displayName": "Анна Волкова", "gender": "female", "age_group": "child",
            "language": "RU", "description": " Юная актриса ", "duration_s": 69.0, "birth_year": 2014 });
        let mut fresh = voice_library::VoiceCard::default();
        fill_card(&mut fresh, &e, true);
        assert_eq!((fresh.display.as_str(), fresh.gender.as_str(), fresh.age.as_str(), fresh.lang.as_str()), ("Анна Волкова", "female", "child", "ru"));
        assert_eq!((fresh.description.as_str(), fresh.birth_year, fresh.duration_s), ("Юная актриса", Some(2014), Some(69.0)));
        let mut own = voice_library::VoiceCard { gender: "male".into(), description: "своё".into(), ..Default::default() };
        fill_card(&mut own, &e, false);
        assert_eq!((own.gender.as_str(), own.description.as_str(), own.display.as_str(), own.age.as_str()), ("male", "своё", "Анна Волкова", "child"));
    }

    async fn response_json(response: Response, status: StatusCode) -> Value {
        assert_eq!(response.status(), status);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn filtered_catalog_keeps_snapshot_information_and_backfills_the_whole_batch_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let revision = "a".repeat(40);
        let entries = json!([
            {"name":"A", "displayName":"Anna", "gender":"female", "language":"RU", "age_group":"adult",
             "description":"catalog", "duration_s":12.0, "birth_year":1992},
            {"name":"B", "displayName":"Bob", "language":"en"}
        ]);
        let legacy = voice_library::VoiceCard {
            source: "russia_voices".into(), description: "mine".into(), gender: "male".into(),
            birth_year: Some(1980), ..Default::default()
        };
        for name in ["A", "B"] {
            fs::write(path.join(format!("{name}.mp3")), b"audio").unwrap();
            voice_library::write_card(path, name, &legacy).unwrap();
        }
        let mut events = Vec::new();
        for (keys, reason) in [
            (["age", "language", "q"], Value::Null),
            (["age_group", "lang", "query"], json!("revision_unavailable")),
        ] {
            let query = std::collections::HashMap::from([
                (keys[0].into(), "adult".into()), (keys[1].into(), "ru".into()), (keys[2].into(), "ann".into()),
                ("gender".into(), "female".into()), ("min_duration".into(), "10".into()), ("max_duration".into(), "14".into()),
            ]);
            let response = catalog_response(path, &query, || {
                Ok(json!({"voices":entries, "revision":revision, "fallback_reason":reason}))
            }, |event| {
                events.push(event);
                true
            });
            assert_eq!(response_json(response, StatusCode::OK).await, json!({
                "voices":[entries[0]], "total":2, "shown":1, "revision":revision, "fallback_reason":reason
            }));
            assert_eq!(events, [json!({"changed":"voices"})]);
            let expected = voice_library::VoiceCard {
                display: "Anna".into(), age: "adult".into(), lang: "ru".into(), duration_s: Some(12.0), ..legacy.clone()
            };
            assert_eq!(voice_library::get(path, "A").unwrap().card, expected);
            assert_eq!(voice_library::get(path, "B").unwrap().card.display, "Bob");
        }
    }

    #[tokio::test]
    async fn a_bad_catalog_fails_before_backfill() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        fs::write(path.join("A.mp3"), b"audio").unwrap();
        let card = voice_library::VoiceCard { source: "russia_voices".into(), ..Default::default() };
        voice_library::write_card(path, "A", &card).unwrap();
        for source in [
            Ok(json!({})), Ok(json!({"voices":{}})), Ok(json!({"voices":[]})),
            Ok(json!({"voices":[{"name":"A","displayName":"Anna"}, null]})),
            Err("source unavailable".to_owned()),
        ] {
            let response = catalog_response(path, &Default::default(), || source, |_| panic!("unexpected event"));
            let error = response_json(response, StatusCode::BAD_GATEWAY).await;
            assert_eq!(error["error"], "catalog_unavailable");
            assert!(error["detail"].as_str().is_some_and(|s| s.contains("voices") || s == "source unavailable"));
            assert_eq!(voice_library::get(path, "A").unwrap().card, card);
        }
    }

    #[test]
    fn backfill_skips_unproven_sources_broken_cards_and_installed_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        fs::create_dir(path.join(".work")).unwrap();
        let mut entries = Vec::new();
        let mut saved = Vec::new();
        for (name, source) in [
            ("local", ""), ("mic", "mic"), ("pack", "pack"), ("RU_Female_guess", ""),
            ("broken", ""), ("old", "russia_voices"), ("installed", "russia_voices"), ("edited", "russia_voices"),
        ] {
            entries.push(json!({"name":name, "displayName":"Catalog", "language":"ru"}));
            fs::write(path.join(format!("{name}.mp3")), b"audio").unwrap();
            let file = path.join(format!("{name}.json"));
            if name == "RU_Female_guess" {
                continue;
            }
            if name == "broken" {
                fs::write(&file, b"{").unwrap();
            } else {
                let card = voice_library::VoiceCard {
                    source: source.into(), source_revision: matches!(name, "old" | "installed").then(|| "b".repeat(40)),
                    description: "mine".into(), favorite: true, ..Default::default()
                };
                voice_library::write_card(path, name, &card).unwrap();
            }
            saved.push((file.clone(), fs::read(file).unwrap()));
            if matches!(name, "installed" | "edited") {
                let receipt = path.join(format!(".work/{name}.snapshot"));
                fs::write(&receipt, b"receipt").unwrap();
                saved.push((receipt, b"receipt".to_vec()));
            }
        }
        backfill_cards(path, &entries, |_| panic!("unexpected event"));
        for (file, bytes) in saved {
            assert_eq!(fs::read(&file).unwrap(), bytes, "{}", file.display());
        }
        assert!(!path.join("RU_Female_guess.json").exists());
    }

    #[test]
    fn invalid_revisions_never_start_a_download_and_mismatch_is_a_json_error() {
        let dir = tempfile::tempdir().unwrap();
        for revision in [
            Value::Null, json!(false), json!(1), json!([]), json!({}), json!(""), json!("main"),
            json!("a".repeat(39)), json!("f".repeat(41)), json!("g".repeat(40)),
        ] {
            let body = json!({"name":"A", "revision":revision});
            let Json(result) = download_response(dir.path(), &body, |_, _, _, _| panic!("unexpected download"),
                |_| panic!("unexpected event"));
            assert_eq!(result, json!({"ok":false, "error":"invalid_revision"}));
        }
        let revision = "A1".repeat(20);
        let body = json!({"name":"A", "revision":revision});
        let response = download_response(dir.path(), &body, |_, name, required, _| {
            assert_eq!(name, "A");
            assert_eq!(required, Some(revision.as_str()));
            Err("refresh_catalog".into())
        }, |_| panic!("unexpected event"));
        assert_eq!(response.0, json!({"ok":false, "error":"refresh_catalog"}));
        assert_eq!(response.into_response().status(), StatusCode::OK);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn download_uses_one_snapshot_per_install_and_propagates_a_refused_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let revision = "c".repeat(40);
        let name = "RU_Female_A";
        let entry = json!({"name":name, "file":"RU_Female_A.mp3", "displayName":"Alex", "language":"EN", "gender":"male"});
        let audio = entry["file"].as_str().unwrap();
        let card_file = format!("{name}.json");
        let mut events = Vec::new();
        let mut calls = 0;
        for attempt in 0..3 {
            let mut body = json!({"name":name});
            if attempt != 0 {
                body["revision"] = json!(revision);
            }
            if attempt == 2 {
                let mut edited = voice_library::get(path, name).unwrap().card;
                edited.display = "My edit".into();
                voice_library::write_card(path, name, &edited).unwrap();
                fs::write(path.join("broken.mp3"), b"other").unwrap();
                fs::write(path.join("broken.json"), b"{").unwrap();
            }
            let Json(result) = download_response(path, &body, |dest, requested, required, prepare| {
                calls += 1;
                assert_eq!(requested, name);
                assert_eq!(required, (attempt != 0).then_some(revision.as_str()));
                let stage = tempfile::tempdir_in(dest).unwrap();
                fs::write(stage.path().join(audio), revision.as_bytes()).unwrap();
                prepare(stage.path(), &entry, &revision)?;
                let card = voice_library::get(stage.path(), name).unwrap().card;
                assert_eq!(card.source, "russia_voices");
                assert_eq!(card.source_revision.as_deref(), Some(revision.as_str()));
                assert_eq!((card.display.as_str(), card.lang.as_str(), card.gender.as_str()), ("Alex", "en", "male"));
                if attempt == 2 {
                    return Err("refusing to replace a local voice or its edits".into());
                }
                for file in [audio, &card_file] {
                    fs::rename(stage.path().join(file), dest.join(file)).unwrap();
                }
                Ok(())
            }, |event| {
                assert_eq!(fs::read(path.join(audio)).unwrap(), revision.as_bytes());
                assert_eq!(voice_library::get(path, name).unwrap().card.display, "Alex");
                events.push(event);
                true
            });
            assert_eq!(calls, attempt + 1);
            if attempt == 2 {
                assert_eq!(result, json!({"ok":false, "error":"refusing to replace a local voice or its edits"}));
                assert_eq!(voice_library::get(path, name).unwrap().card.display, "My edit");
                assert_eq!(events.len(), 2);
            } else {
                assert_eq!(result["ok"], true);
                assert_eq!(result["voices"][0]["card"]["source_revision"], revision);
                assert_eq!(events, vec![json!({"changed":"voices"}); attempt + 1]);
            }
        }
    }

    #[test]
    fn a_card_write_failure_stops_publication() {
        let dir = tempfile::tempdir().unwrap();
        let Json(result) = download_response(dir.path(), &json!({"name":"A"}), |dest, _, _, prepare| {
            let stage = tempfile::tempdir_in(dest).unwrap();
            fs::write(stage.path().join("A.mp3"), b"audio").unwrap();
            fs::create_dir(stage.path().join("A.json")).unwrap();
            prepare(stage.path(), &json!({"name":"A"}), &"a".repeat(40))?;
            panic!("a directory cannot be replaced with a card")
        }, |_| panic!("unexpected event"));
        assert_eq!(result["ok"], false);
        assert!(result["error"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

/// The voices of the library that came from the catalogue before their cards kept its data get it now.
fn backfill_cards(voices_dir: &Path, catalog: &[Value], publish: impl FnOnce(Value) -> bool) {
    let mut changed = false;
    let (voices, broken) = voice_library::list(voices_dir);
    for (name, err) in broken {
        tracing::warn!("voices: cannot read the card of {name}: {err}");
    }
    for v in voices {
        if v.card.source != "russia_voices" || v.card.source_revision.is_some() || !v.card.display.is_empty() {
            continue;
        }
        let Some(e) = catalog.iter().find(|e| e["name"] == v.name.as_str()) else { continue };
        // Even if a local edit removed source_revision, a receipted card belongs to the installed snapshot.
        let receipt = voices_dir.join(".work").join(format!("{}.snapshot", v.name));
        match receipt.try_exists() {
            Ok(true) => continue,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!("voices: cannot check {}: {err}", receipt.display());
                continue;
            }
        }
        let mut card = v.card.clone();
        fill_card(&mut card, e, false);
        if card != v.card {
            match voice_library::write_card(voices_dir, &v.name, &card) {
                Ok(()) => changed = true,
                Err(err) => tracing::warn!("voices: the card of {} keeps its old data: {err}", v.name),
            }
        }
    }
    if changed {
        publish(json!({ "changed": "voices" }));
    }
}

fn catalog_response(
    dir: &Path,
    q: &std::collections::HashMap<String, String>,
    load: impl FnOnce() -> Result<Value, String>,
    publish: impl FnOnce(Value) -> bool,
) -> Response {
    let result = load().and_then(|catalog| {
        let voices = catalog["voices"].as_array().filter(|rows| !rows.is_empty())
            .ok_or("catalog: expected a non-empty voices array")?;
        if voices.iter().any(|entry| !entry["name"].as_str().is_some_and(|name| !name.trim().is_empty())) {
            return Err("catalog: invalid voice name in voices array".into());
        }
        backfill_cards(dir, voices, publish);
        let filter = record::CatalogFilter {
            gender: q.get("gender").cloned(),
            age_group: q.get("age").or_else(|| q.get("age_group")).cloned(),
            language: q.get("language").or_else(|| q.get("lang")).cloned(),
            query: q.get("q").or_else(|| q.get("query")).cloned(),
            min_duration: q.get("min_duration").and_then(|s| s.parse().ok()),
            max_duration: q.get("max_duration").and_then(|s| s.parse().ok()),
        };
        let filtered = record::filter_catalog(voices, &filter);
        Ok(json!({
            "voices": filtered, "total": voices.len(), "shown": filtered.len(),
            "revision": catalog["revision"], "fallback_reason": catalog["fallback_reason"]
        }))
    });
    match result {
        Ok(value) => Json(value).into_response(),
        Err(e) => {
            tracing::warn!("voices: catalog unavailable: {e}");
            (StatusCode::BAD_GATEWAY, Json(json!({ "error": "catalog_unavailable", "detail": e }))).into_response()
        }
    }
}

/// GET /voices/catalog — каталог доп-голосов (HF датасет nerualdreming/russia_voices): на каждый голос name, file,
/// displayName, пол, возраст (adult/child), язык, описание, длительность, год рождения, URL-превью, размер, SHA-256,
/// размер txt. Необязательные query-фильтры (их же шлёт MCP): gender, age, language, q (имя/описание), min_duration,
/// max_duration — сервер отдаёт отобранное и сколько всего. Hugging Face не ответил — 502 {error, detail}.
pub(super) async fn voices_catalog(State(st): State<AppState>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let dir = st.voices_dir.clone();
    match tokio::task::spawn_blocking(move || catalog_response(&dir, &q, record::catalog, app::events::publish)).await {
        Ok(response) => response,
        Err(e) => join_failure(e),
    }
}


/// GET /voice-gate — the gate's settings, whether the owner has enrolled, and the wake words on offer.
pub(super) async fn voice_gate_get(State(st): State<AppState>) -> Response {
    let cfg = crate::voice_gate::config(&st.models_root);
    Json(json!({
        "enabled": cfg.enabled,
        "threshold": cfg.threshold,
        "wake_word": cfg.wake_word,
        "wake_lang": cfg.wake_lang,
        "wake_threshold": cfg.wake_threshold,
        "autostart": cfg.autostart,
        "enrolled": crate::voice_gate::enrolled(&st.models_root),
        "stale": crate::voice_gate::stale(&st.models_root),
        "wake_words": crate::voice_gate::wake_words(),
    }))
    .into_response()
}

/// POST /voice-gate {enabled?, threshold?, wake_word?, wake_lang?, autostart?} — save the gate's settings.
pub(super) async fn voice_gate_set(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let mut cfg = crate::voice_gate::config(&st.models_root);
    if let Some(v) = body.get("enabled").and_then(Value::as_bool) {
        cfg.enabled = v;
    }
    if let Some(v) = body.get("threshold").and_then(Value::as_f64) {
        cfg.threshold = (v as f32).clamp(0.0, 1.0);
    }
    if let Some(v) = body.get("wake_threshold").and_then(Value::as_f64) {
        cfg.wake_threshold = (v as f32).clamp(0.0, 1.0);
    }
    if body.get("wake_word").is_some() {
        cfg.wake_word = body.get("wake_word").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string());
    }
    if body.get("wake_lang").is_some() {
        cfg.wake_lang = body.get("wake_lang").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    }
    if let Some(v) = body.get("autostart").and_then(Value::as_bool) {
        cfg.autostart = v;
    }
    if let Err(e) = crate::voice_gate::save_config(&st.models_root, &cfg) {
        return internal_error(e);
    }
    // a wake word needs its recogniser; if it is not on disk yet, pull it in the background (progress in /setup/status)
    // so it is ready by the time Live runs — never let the gate fail silently for a missing model
    let wake_downloading = cfg.wake_word.is_some() && !crate::wake_word::model_path(&st.models_root).is_file();
    if wake_downloading {
        let _ = st.downloads.start(vec!["wake-word".into()]); // "busy" just means a download is already under way
    }
    // the full state, as GET returns it, so a caller can replace its state with the reply and not lose a field
    Json(json!({ "enabled": cfg.enabled, "threshold": cfg.threshold, "wake_word": cfg.wake_word, "wake_lang": cfg.wake_lang, "wake_threshold": cfg.wake_threshold, "autostart": cfg.autostart, "enrolled": crate::voice_gate::enrolled(&st.models_root), "wake_words": crate::voice_gate::wake_words(), "wake_downloading": wake_downloading })).into_response()
}

/// POST /voice-gate/enroll — learn the owner's voice from the last microphone recording (`.mic-test.wav`). The model is
/// pulled on first use. One recording, in order: recognise it (ASR) so the person sees their voice was captured, then
/// reuse the same recording for the voiceprint. CPU: a short clip is light and keeps off the GPU the agent uses.
pub(super) async fn voice_gate_enroll(State(st): State<AppState>) -> Response {
    let (repo, models, workspace) = (st.repo_root.clone(), st.models_root.clone(), st.workspace.clone());
    let done = tokio::task::spawn_blocking(move || -> Result<(f64, String), String> {
        app::ensure_components(&repo, &["voice-gate"], &|_| {})?;
        let wav = mic_test_path(&workspace);
        if !wav.is_file() {
            return Err(t!("record-test-none"));
        }
        // recognise what was said first, with the studio's own recogniser, so the person sees their voice came through;
        // nothing recognised means silence or noise, not a voice to enrol — reject so they can speak and retry.
        let text = super::asr::transcribe(&repo, &models, &wav, "auto", "").map(|h| h.text.trim().to_string()).unwrap_or_default();
        if text.is_empty() {
            return Err(t!("voice-gate-not-heard"));
        }
        let tmp = tempfile::Builder::new().prefix("enroll-").tempdir().map_err(|e| e.to_string())?;
        let k = tmp.path().join("16k.wav");
        crate::audio::media::to_16k_mono(&wav, &k)?;
        let (samples, _) = crate::audio::wavio::read_mono_f32(&k)?;
        if (samples.len() as f64 / crate::voice_gate::SR as f64) < 1.0 {
            return Err(t!("voice-gate-too-short"));
        }
        let seconds = crate::voice_gate::enroll(&models, false, &samples)?;
        Ok((seconds, text))
    })
    .await;
    match done {
        Ok(Ok((seconds, text))) => Json(json!({ "enrolled": true, "seconds": (seconds * 100.0).round() / 100.0, "text": text })).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, Json(json!({ "error": "enroll_failed", "detail": e }))).into_response(),
        Err(e) => join_failure(e),
    }
}


/// POST /voice-gate/test {on} — start or stop the live voice check: while on, the microphone records and the most
/// recent speech is matched against the enrolled voice (see GET /voice-gate/score), so the person speaks and watches
/// how the model hears them and tunes the sensitivity by it. The microphone is the person's: an agent only reads.
pub(super) async fn voice_gate_test(State(st): State<AppState>, headers: HeaderMap, body: Option<Json<Value>>) -> Response {
    if tools::by_agent(&headers) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "mic_only_person", "detail": t!("mic-only-person") }))).into_response();
    }
    let on = body.as_ref().and_then(|Json(v)| v.get("on")).and_then(Value::as_bool).unwrap_or(false);
    if !on {
        record::tap(None);
        let _ = record::stop();
        crate::voice_gate::test_clear();
        return Json(json!({ "testing": false })).into_response();
    }
    let path = mic_test_path(&st.workspace);
    // tap set before the recording starts, so the window fills from its first sound; the recorder's device rate is
    // resampled to the 16 kHz the voice model wants.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
    record::tap(Some(tx));
    crate::voice_gate::test_clear();
    match tokio::task::spawn_blocking(move || record::start_test(&path, None)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            record::tap(None);
            return (StatusCode::CONFLICT, Json(json!({ "error": "record_busy", "detail": e }))).into_response();
        }
        Err(e) => {
            record::tap(None);
            return join_failure(e);
        }
    }
    std::thread::spawn(move || {
        while let Ok(chunk) = rx.recv() {
            let rate = record::rate().max(1);
            crate::voice_gate::test_push(&crate::audio::wavio::to_16k(&chunk, rate));
        }
    });
    say_api::guard_mic(st.workspace.clone());
    Json(json!({ "testing": true })).into_response()
}

/// GET /voice-gate/score — the live match of the voice check (POST /voice-gate/test) against the enrolled voice, 0..=1,
/// and the configured threshold; `ready` is false until there is enough speech. The person compares the two to tune the
/// sensitivity in real time.
pub(super) async fn voice_gate_score(State(st): State<AppState>) -> Response {
    let models = st.models_root.clone();
    let done = tokio::task::spawn_blocking(move || -> Result<(Option<f32>, f32), String> {
        let score = crate::voice_gate::test_score(&models)?;
        Ok((score, crate::voice_gate::config(&models).threshold))
    })
    .await;
    match done {
        Ok(Ok((score, threshold))) => Json(json!({ "score": score.map(|s| (s * 100.0).round() / 100.0), "threshold": threshold, "ready": score.is_some() })).into_response(),
        Ok(Err(e)) => internal_error(e),
        Err(e) => join_failure(e),
    }
}


/// GET /voice-gate/wake-score — the live phone overlap of the voice check (POST /voice-gate/test) with the configured
/// wake phrase, 0..=1, and the wake threshold; `ready` is false until there is enough speech or no phrase is set. The
/// person says the phrase and watches whether, and how strongly, it is recognised, trying different voices.
pub(super) async fn voice_gate_wake_score(State(st): State<AppState>) -> Response {
    let models = st.models_root.clone();
    let done = tokio::task::spawn_blocking(move || -> Result<(Option<f32>, f32), String> {
        let score = crate::voice_gate::wake_test_score(&models)?;
        Ok((score, crate::voice_gate::config(&models).wake_threshold))
    })
    .await;
    match done {
        Ok(Ok((score, threshold))) => Json(json!({ "score": score.map(|s| (s * 100.0).round() / 100.0), "threshold": threshold, "ready": score.is_some() })).into_response(),
        Ok(Err(e)) => internal_error(e),
        Err(e) => join_failure(e),
    }
}

/// DELETE /voice-gate/owner — forget the enrolled voice (the privacy delete).
pub(super) async fn voice_gate_forget(State(st): State<AppState>) -> Response {
    match crate::voice_gate::forget_owner(&st.models_root) {
        Ok(()) => Json(json!({ "enrolled": false })).into_response(),
        Err(e) => internal_error(e),
    }
}

type PrepareCard = fn(&Path, &Value, &str) -> Result<(), String>;

fn download_response(
    dir: &Path,
    body: &Value,
    fetch: impl FnOnce(&Path, &str, Option<&str>, PrepareCard) -> Result<(), String>,
    publish: impl FnOnce(Value) -> bool,
) -> Json<Value> {
    let Some(name) = body.get("name").and_then(Value::as_str) else {
        return Json(json!({ "ok": false, "error": t!("voices-bad-name") }));
    };
    let required = match body.get("revision") {
        None => None,
        Some(Value::String(s)) if s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()) => Some(s.as_str()),
        Some(_) => return Json(json!({ "ok": false, "error": "invalid_revision" })),
    };
    let result = fetch(dir, name, required, |stage, entry, revision| {
        let name = entry["name"].as_str().ok_or_else(|| t!("voices-bad-name"))?;
        let mut card = voice_library::VoiceCard {
            source: "russia_voices".into(),
            source_revision: Some(revision.to_owned()),
            ..voice_library::guess_card(name)
        };
        fill_card(&mut card, entry, true);
        voice_library::write_card(stage, name, &card)
    });
    if let Err(e) = result {
        return Json(json!({ "ok": false, "error": e }));
    }
    publish(json!({ "changed": "voices" }));
    Json(json!({ "ok": true, "voices": voice_api::listing(dir)["voices"] }))
}

/// POST /voices/get {name, revision?} — скачать голос вместе с карточкой из одной ревизии каталога.
pub(super) async fn voices_get(State(st): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let dir = st.voices_dir.clone();
    match tokio::task::spawn_blocking(move || {
        download_response(&dir, &body, record::fetch_voice_snapshot, app::events::publish)
    }).await {
        Ok(response) => response,
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

/// POST /voices/download-pack — скачать пак голосов (VibeVoice) и распаковать в каталог голосов.
pub(super) async fn voices_download_pack(State(st): State<AppState>) -> Response {
    let dir = st.voices_dir.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        record::download_pack(&dir, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::VoicesPack, None), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => enqueue_error(e),
    }
}
