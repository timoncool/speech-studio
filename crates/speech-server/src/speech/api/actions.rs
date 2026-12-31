use super::{
    jobs, joined, json, paths, refuse, sp, speech_jobs,
    AppState, AxPath, IntoResponse, Json, Response, SpeechPaths, State, StatusCode, Value,
};

/// GET /projects/{pid}/timeline — блоки проекта на общей шкале экспорта с перекрытиями.
pub async fn timeline(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let ws = p.workspace.clone();
    match joined(tokio::task::spawn_blocking(move || {
        let project = crate::speech::load(&ws, &pid).map_err(|e| (StatusCode::NOT_FOUND, "no_project", e))?;
        speech_jobs::timeline_for(&p, &pid, &project).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, "timeline_failed", e))
    }).await) {
        Ok(Ok(rows)) => Json(json!({ "blocks": rows })).into_response(),
        Ok(Err((code, kind, e))) => refuse(code, kind, e),
        Err(r) => r,
    }
}

/// GET /projects/{pid}/export-check — что мешает экспорту.
pub async fn quality(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    match joined(tokio::task::spawn_blocking(move || crate::speech::load(&p.workspace, &pid).map(|project| speech_jobs::quality(&p, &project))).await) {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
    }
}

/// A failed take mended where it went wrong, or the block voiced again when it cannot be.
pub async fn fix(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::fix_take(&p, &pid2, &bid, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

#[derive(serde::Deserialize)]
struct TimedFragment {
    from: usize,
    to: usize,
    text: String,
    expect_text: String,
    expect_take: u32,
    expect_file: String,
    expect_ref_file: String,
    expect_key: String,
    expect_cut: Value,
}

/// POST /projects/{pid}/blocks/{bid}/fragment {from, to, text, expect_text?, expect_take?, keep_timing?} — `text` replaces the chars
/// `from..to` (Unicode scalar indices) of the block's text and is voiced again in the block's voice and direction, put in
/// place of the words it replaced in the active take by the word times the check heard; a job. `expect_text`/`expect_take`
/// name the text and active take the window measured the range on: a block changed while the job waited in the queue is
/// refused. An agent that reads the block it passes the range for sends neither.
pub async fn fragment(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>, Json(body): Json<Value>) -> Response {
    let project = match crate::speech::load(&st.workspace, &pid) {
        Ok(project) => project,
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
    };
    let p = paths(&st);
    let bad = || refuse(StatusCode::BAD_REQUEST, "bad_request", t!("speech-fragment-bad-range"));
    let (from, to, phrase, source) = match body.get("keep_timing") {
        Some(Value::Bool(true)) => {
            let Ok(request) = serde_json::from_value::<TimedFragment>(body) else { return bad() };
            let Ok(cut) = serde_json::from_value::<Option<[f64; 2]>>(request.expect_cut) else { return bad() };
            if request.from >= request.to || request.to > request.expect_text.chars().count() || request.text.trim().is_empty()
                || [&request.expect_text, &request.expect_file, &request.expect_ref_file, &request.expect_key]
                    .iter().any(|s| s.trim().is_empty())
                || cut.is_some_and(|[a, z]| !a.is_finite() || !z.is_finite() || a < 0.0 || a >= z)
            {
                return bad();
            }
            let (paths, book, id) = (p.clone(), pid.clone(), bid.clone());
            let snapshot = joined(tokio::task::spawn_blocking(crate::app::carry(move || {
                let b = project.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.clone()))?;
                let source = speech_jobs::FragmentSource::timed(&paths, &book, &project, b, &request.expect_text,
                    request.expect_take, &request.expect_file, &request.expect_ref_file, &request.expect_key, cut)?;
                Ok::<_, String>((request.from, request.to, request.text, Some(source)))
            })).await);
            match snapshot {
                Ok(Ok(input)) => input,
                Ok(Err(e)) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
                Err(response) => return response,
            }
        }
        None | Some(Value::Bool(false)) => {
            let from = body.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
            let to = body.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
            let phrase = body.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            if to <= from || phrase.trim().is_empty() {
                return bad();
            }
            let source = match body.get("expect_text").and_then(Value::as_str) {
                Some(text) => Some(speech_jobs::FragmentSource {
                    text: text.to_string(),
                    take: body.get("expect_take").and_then(Value::as_u64).map(|n| n as u32),
                    timing: None,
                }),
                None => project.blocks().find(|b| b.id == bid).map(|b| speech_jobs::FragmentSource {
                    text: b.text.clone(), take: b.active, timing: None,
                }),
            };
            (from, to, phrase, source)
        }
        Some(_) => return bad(),
    };
    let pid2 = pid.clone();
    let bid2 = bid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::revoice_range(&p, &pid2, &bid2, from, to, &phrase, source.as_ref(), &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// A blind comparison: a take of the block by each of two engines (and voices), for the window to play unnamed.
pub async fn ab(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let sides: Vec<sp::AbSide> = match serde_json::from_value(body.get("sides").cloned().unwrap_or(Value::Null)) {
        Ok(s) => s,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_ab", e.to_string()),
    };
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::ab_takes(&p, &pid2, &bid, &sides, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// The ready takes checked by recognition now: `ids`, or all not checked yet.
pub async fn check(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let ids: Option<Vec<String>> = body.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::check_ready(&p, &pid2, ids.as_deref(), &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub struct ExportQuery {
    chapter: Option<String>,
    scope: Option<String>,
    template: Option<String>,
    subfolder: Option<String>,
    per_block: Option<bool>,
}

impl axum::extract::FromRef<AppState> for SpeechPaths {
    fn from_ref(state: &AppState) -> Self {
        paths(state)
    }
}

pub async fn export_check(
    State(p): State<SpeechPaths>, AxPath(pid): AxPath<String>, axum::extract::Query(query): axum::extract::Query<ExportQuery>,
) -> Response {
    if query.chapter.is_some() && query.scope.is_some() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "chapter and scope cannot be combined");
    }
    let scope = match query.scope.as_deref() {
        Some(scope) => match speech_jobs::ExportScope::parse_json(scope) {
            Ok(scope) => Some(scope),
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e),
        },
        None => None,
    };
    let opts = speech_jobs::ExportOpts {
        format: "wav".into(),
        chapter: query.chapter,
        per_block: query.per_block.unwrap_or(false),
        part_minutes: None,
        per_chapter: false,
        stems: false,
        allow_duration: false,
        allow_unvoiced: false,
        quality: Default::default(),
    };
    let request = speech_jobs::ExportRequest {
        scope,
        template: query.template,
        subfolder: query.subfolder,
        retry: None,
    };
    let res = joined(tokio::task::spawn_blocking(move || {
        let project = crate::speech::load(&p.workspace, &pid).map_err(|e| (StatusCode::NOT_FOUND, "no_project", e))?;
        speech_jobs::validate_export_request(&project, &opts, &request)
            .map_err(|e| (StatusCode::BAD_REQUEST, "bad_request", e))?;
        speech_jobs::export_check_sources(&p, &pid, &project, opts.chapter.as_deref(), request.scope.as_ref())
            .map_err(|e| (StatusCode::BAD_REQUEST, "bad_request", e))
    }).await);
    match res {
        Ok(Ok((problems, sources))) => Json(json!({ "problems": problems, "sources": sources })).into_response(),
        Ok(Err((code, kind, e))) => refuse(code, kind, e),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Query;

    #[tokio::test]
    async fn verify29_pace_timeline_forecasts_only_from_comparable_takes() {
        use axum::body::{to_bytes, Body};
        use axum::http::Request;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let paths = test_paths(root.path());
        let pid = sp::new_id();
        let dir = paths.workspace.join(&pid).join("takes");
        std::fs::create_dir_all(&dir).unwrap();
        let mut project = sp::from_lines("Book", &["Mama mama mama."; 10].join("\n"), "N");
        project.settings.engine = "supertonic".into();
        project.settings.lang = "en".into();
        project.settings.timeline = true;
        project.settings.one_voice = false;
        project.settings.lead_into_silence = false;
        let preset = crate::engines::get("supertonic").unwrap().presets[0].id.to_string();
        let other = crate::engines::get("supertonic").unwrap().presets[1].id.to_string();
        for (i, b) in project.chapters[0].blocks.iter_mut().enumerate() {
            b.voice = (i % 2 == 1).then(|| other.clone());
            if i < 9 {
                b.start = Some(i as f64 * 2.0);
                b.end = Some(i as f64 * 2.0 + 2.0);
            }
        }
        project.chapters[0].blocks[9].voice = Some("F3".into());
        project.chapters[0].blocks[7].text = "ZX".into();
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: "expand".into(), find: "ZX".into(), say: "mama mama mama".into(),
            voice: other.clone(), ..Default::default()
        });
        let digest = |s: &str| format!("blake3:{}", blake3::hash(s.as_bytes()).to_hex());
        let keys = speech_jobs::keys_checked(&paths, &project).unwrap();
        let speed = project.settings.params.speed;
        for (i, duration) in [1.0, 3.0, 1.1, 3.1, 0.9, 2.9].into_iter().enumerate() {
            let b = &mut project.chapters[0].blocks[i];
            let file = format!("{i}.wav");
            let path = dir.join(&file);
            crate::audio::wavio::write_mono_f32(&path, &vec![0.1; (duration * 24000.0) as usize], 24000).unwrap();
            b.active = Some(1);
            b.takes.push(sp::Take {
                n: 1, file, duration, bytes: path.metadata().unwrap().len(), text: b.text.clone(),
                voice: b.voice.clone().unwrap_or_else(|| preset.clone()), engine: "supertonic:int8".into(),
                spoken_text: Some(b.text.clone()),
                origin: Some(sp::TakeOrigin::Rendered {
                    app_version: "1.0".into(), engine: "supertonic".into(), model: "supertonic:int8".into(),
                    weights: sp::WeightOrigin::Unknown, manifest_revisions: vec![],
                    voice: sp::VoiceOrigin::Preset { id: digest(b.voice.as_deref().unwrap_or(&preset)) },
                    language: Some("en".into()), direction_digest: None, engine_speed: Some(speed),
                    rates: vec![1.0], rate_chars: vec![15], fit_stretch: 1.0,
                }),
                key: keys[&b.id].clone(), source: "synth".into(), fit_stretch: 1.0, native_speed: 1.0,
                ..Default::default()
            });
        }
        let app = crate::build_router(AppState::new(root.path()));
        let get = || {
            let request = Request::get(format!("/projects/{pid}/timeline"))
                .header("host", "127.0.0.1:8797").body(Body::empty()).unwrap();
            let router = app.clone();
            async move {
                let response = router.oneshot(request).await.unwrap();
                let status = response.status();
                let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
                assert_eq!(status, StatusCode::OK, "{body}");
                body["blocks"].as_array().unwrap().clone()
            }
        };
        crate::speech::save(&paths.workspace, &pid, &project).unwrap();
        let rows = get().await;
        assert_eq!(rows.len(), 10);
        assert!(rows[..6].iter().all(|row| row.get("forecast").is_none()));
        for (i, seconds, overflow) in [(6, 1.0, false), (7, 3.0, true)] {
            let forecast = &rows[i]["forecast"];
            assert_eq!(forecast["source"], "voice", "{forecast}");
            assert_eq!(forecast["samples"], 3);
            assert_eq!(forecast["seconds"], seconds);
            assert!((forecast["spread"].as_f64().unwrap() - 0.1).abs() < 1e-8);
            assert_eq!(forecast["available"], 2.0);
            assert_eq!(forecast["overflow"], overflow);
            assert_eq!(rows[i]["end"].as_f64().unwrap() - rows[i]["start"].as_f64().unwrap(), seconds);
        }
        let shown = super::super::shown(&paths, &pid, &project);
        assert_eq!(shown["status"][&project.chapters[0].blocks[6].id]["fit"], "fits");
        assert_eq!(shown["status"][&project.chapters[0].blocks[7].id]["fit"], "impossible");
        let mut unknown = project.clone();
        unknown.chapters[0].blocks[1].takes[0].origin = None;
        crate::speech::save(&paths.workspace, &pid, &unknown).unwrap();
        assert_eq!(get().await[7]["forecast"]["source"], "table");
        let table = dub_core::fit::estimate("Mama mama mama.", dub_core::fit::table_cps("en"));
        assert_eq!(rows[9]["forecast"], json!({"source":"table","seconds":table,"samples":0}));

        let mut gap = project.clone();
        gap.chapters[0].blocks[8].start = Some(18.0);
        gap.chapters[0].blocks[8].end = Some(20.0);
        crate::speech::save(&paths.workspace, &pid, &gap).unwrap();
        let rows = get().await;
        assert_eq!(rows[7]["forecast"]["available"], 4.0);
        assert_eq!(rows[7]["forecast"]["overflow"], false);

        let mut cloud = project.clone();
        cloud.settings.engine = "google".into();
        cloud.settings.cloud_voice = " Kore ".into();
        cloud.dictionary[0].voice = "Kore".into();
        cloud.settings.lead_into_silence = true;
        cloud.chapters[0].blocks[6].end = Some(13.0);
        let keys = speech_jobs::keys_checked(&paths, &cloud).unwrap();
        let provider = crate::app::google::setup(&paths.models_root, "", "Kore").unwrap();
        for (i, b) in cloud.chapters[0].blocks[..6].iter_mut().enumerate() {
            let take = &mut b.takes[0];
            take.engine = format!("google:{}", provider.model);
            take.voice = if i % 2 == 1 { "Kore" } else { "Puck" }.into();
            take.key = keys[&b.id].clone();
            take.origin = Some(sp::TakeOrigin::Rendered {
                app_version: "1.0".into(), engine: "google".into(), model: digest(&provider.model),
                weights: sp::WeightOrigin::NotApplicable, manifest_revisions: vec![],
                voice: sp::VoiceOrigin::Cloud { id: Some(digest(&take.voice)) },
                language: None, direction_digest: None, engine_speed: None,
                rates: vec![1.0], rate_chars: vec![15], fit_stretch: 1.0,
            });
        }
        crate::speech::save(&paths.workspace, &pid, &cloud).unwrap();
        let rows = get().await;
        let forecast = &rows[7]["forecast"];
        assert_eq!(forecast["source"], "voice");
        assert_eq!(forecast["samples"], 3);
        assert_eq!(forecast["seconds"], 3.0);
        assert!(forecast["available"].as_f64().unwrap() > 2.0);
        assert!(rows[7]["start"].as_f64().unwrap() < 14.0);

        cloud.chapters[0].blocks[6].text = "Mama.".into();
        cloud.chapters[0].blocks[8].start = Some(16.9);
        crate::speech::save(&paths.workspace, &pid, &cloud).unwrap();
        let rows = get().await;
        assert_eq!(rows[7]["forecast"]["overflow"], false);
        assert!(rows[7]["end"].as_f64().unwrap() <= 16.9);
        assert!(rows[8]["overlap"].is_null());

        for provider in ["fal", "runware"] {
            let mut incomplete = project.clone();
            incomplete.settings.engine = provider.into();
            incomplete.settings.cloud_model.clear();
            for i in [0, 2, 4, 6] {
                incomplete.chapters[0].blocks[i].engine = Some(project.settings.engine.clone());
            }
            let keys = speech_jobs::keys_checked(&paths, &incomplete).unwrap();
            for i in [0, 2, 4] {
                let block = &mut incomplete.chapters[0].blocks[i];
                block.takes[0].key = keys[&block.id].clone();
            }
            crate::speech::save(&paths.workspace, &pid, &incomplete).unwrap();
            let rows = get().await;
            assert_eq!(rows.len(), 10);
            assert_eq!(rows[6]["forecast"]["source"], "voice");
            assert_eq!(rows[7]["forecast"]["source"], "table");
            assert_eq!(rows[7]["forecast"]["samples"], 0);
            assert!(rows[7]["forecast"]["seconds"].as_f64().unwrap() > 0.0);
        }

        project.chapters[0].blocks[1].text = "Changed.".into();
        crate::speech::save(&paths.workspace, &pid, &project).unwrap();
        let rows = get().await;
        assert_eq!(rows[6]["forecast"]["source"], "voice");
        assert_eq!(rows[7]["forecast"]["source"], "table");
        assert!(rows[7]["forecast"].get("spread").is_none());
    }

    fn test_paths(root: &std::path::Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(),
            workspace: root.join("workspace"),
            voices_dir: root.join("voices"),
            models_root: root.join("models"),
        }
    }

    #[tokio::test]
    async fn timed_fragment_requires_the_exact_active_recording_before_enqueue() {
        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new(root.path());
        state.models_root = root.path().join("models");
        let p = paths(&state);
        let pid = sp::new_id();
        let project = p.timed_recordings(&pid);
        let b = &project.chapters[0].blocks[0];
        let active = &b.takes[1];
        let reference = b.own_ref.as_ref().unwrap();
        let request = json!({
            "from":4, "to":7, "text":"dos", "keep_timing":true,
            "expect_text":b.text, "expect_take":active.n, "expect_file":active.file,
            "expect_ref_file":reference.file, "expect_key":active.key, "expect_cut":active.cut,
        });
        let send = |body| fragment(State(state.clone()), AxPath((pid.clone(), b.id.clone())), Json(body));
        // Keep accepted requests queued; this test exercises the HTTP boundary, not the engines.
        let (release, wait) = std::sync::mpsc::channel();
        let (_, finished) = state.jobs.enqueue_awaitable(jobs::JobMeta::new(jobs::JobKind::Synth, None),
            Box::new(move |_| { wait.recv().map_err(|e| e.to_string())?; Ok(Value::Null) })).await.unwrap();
        for key in ["from", "to", "text", "expect_text", "expect_take", "expect_file", "expect_ref_file", "expect_key", "expect_cut"] {
            let mut bad = request.clone();
            bad.as_object_mut().unwrap().remove(key);
            assert_eq!(send(bad).await.status(), StatusCode::BAD_REQUEST, "{key}");
        }
        for (key, value) in [
            ("keep_timing", json!("true")), ("keep_timing", Value::Null), ("from", json!(-1)),
            ("to", json!(500)), ("text", json!(" ")), ("expect_text", json!(" ")),
            ("expect_text", json!("stale")), ("expect_take", Value::Null), ("expect_take", json!(1)),
            ("expect_take", json!(4294967298u64)), ("expect_file", json!("other.flac")),
            ("expect_ref_file", json!("other.wav")), ("expect_ref_file", json!(123)),
            ("expect_key", json!(" ")), ("expect_key", json!("other")), ("expect_key", Value::Null),
            ("expect_cut", Value::Null), ("expect_cut", json!([0.5])), ("expect_cut", json!([0.5, 7.4])),
            ("expect_cut", json!([7.5, 0.5])), ("expect_cut", json!([-1.0, 7.5])),
        ] {
            let mut bad = request.clone();
            bad[key] = value;
            assert_eq!(send(bad).await.status(), StatusCode::BAD_REQUEST, "{key}");
        }
        let mut uncut = project.clone();
        uncut.chapters[0].blocks[0].takes[1].cut = None;
        let mut null_cut = request.clone();
        null_cut["expect_cut"] = Value::Null;
        for (book, body) in [
            (&project, request.clone()), (&uncut, null_cut),
            (&project, json!({"from":4, "to":7, "text":"dos"})),
        ] {
            crate::speech::save(&p.workspace, &pid, book).unwrap();
            let response = send(body).await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let data = serde_json::from_slice::<Value>(&bytes).unwrap();
            state.jobs.cancel(data["job_id"].as_str().unwrap()).await.unwrap();
            assert_eq!(&crate::speech::load(&p.workspace, &pid).unwrap().chapters[0].blocks[0], &book.chapters[0].blocks[0]);
        }
        release.send(()).unwrap();
        finished.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn timed_fragment_refuses_a_substituted_recording_even_with_current_metadata() {
        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new(root.path());
        state.models_root = root.path().join("models");
        let p = paths(&state);
        let pid = sp::new_id();
        let project = p.timed_recordings(&pid);
        let b = &project.chapters[0].blocks[0];
        let active = &b.takes[1];
        let request = json!({
            "from":4, "to":7, "text":"dos", "keep_timing":true,
            "expect_text":b.text, "expect_take":active.n, "expect_file":active.file,
            "expect_ref_file":b.own_ref.as_ref().unwrap().file, "expect_key":active.key, "expect_cut":active.cut,
        });
        let dir = speech_jobs::takes_dir(&p, &pid);
        assert_eq!(active.bytes, b.takes[0].bytes);
        std::fs::copy(dir.join(&b.takes[0].file), dir.join(&active.file)).unwrap();
        let response = fragment(State(state), AxPath((pid.clone(), b.id.clone())), Json(request)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap().chapters[0].blocks[0], *b);
    }

    #[tokio::test]
    async fn whole_book_dictionary_failure_is_a_problem_not_an_http_refusal() {
        use crate::text::pron_dict;
        let root = tempfile::tempdir().unwrap();
        let p = test_paths(root.path());
        let pid = sp::new_id();
        let project = sp::from_marked_text("Book", "# Intro\nOne.", "N");
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        let dictionary = pron_dict::global_path(&p.repo_root);
        std::fs::write(&dictionary, "{").unwrap();
        let check = |chapter| export_check(State(p.clone()), AxPath(pid.clone()), Query(ExportQuery { chapter, ..Default::default() }));
        let response = check(None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
        let data = serde_json::from_slice::<Value>(&body).unwrap();
        let problems = &data["problems"];
        assert_eq!(problems.as_array().unwrap().len(), 1);
        assert_eq!(problems[0]["state"], "dictionary_error");
        assert!(problems[0]["detail"].as_str().unwrap().contains(&dictionary.display().to_string()));
        let montage_error = crate::speech::review_montage::Inputs::read(&p, &pid).err().unwrap();
        assert_eq!(problems[0]["detail"], montage_error);
        assert_eq!(check(Some(project.chapters[0].id.clone())).await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(check(Some("unknown".into())).await.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn whole_book_with_no_exportable_blocks_is_refused_before_publication() {
        let root = tempfile::tempdir().unwrap();
        let p = test_paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_lines("Book", "(тихо)\n（小声）\nHidden", "N");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.chapters[0].blocks[2].hidden = true;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let exports = p.workspace.join(&pid).join("exports");
        std::fs::create_dir_all(&exports).unwrap();
        std::fs::write(exports.join("Book.wav"), b"previous export").unwrap();

        let response = export_check(State(p.clone()), AxPath(pid.clone()), Query(ExportQuery::default())).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
        let error = serde_json::from_slice::<Value>(&body).unwrap();
        assert_eq!(error["error"], "bad_request");
        assert_eq!(error["detail"], t!("speech-export-empty").to_string());
        assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap(), project);
        assert_eq!(std::fs::read(exports.join("Book.wav")).unwrap(), b"previous export");
        assert_eq!(std::fs::read_dir(exports).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn chapter_query_selects_only_the_named_id() {
        let root = tempfile::tempdir().unwrap();
        let p = test_paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_marked_text("Book", "# Intro\nOne.\n# Intro\nTwo.", "N");
        let id = project.chapters[1].id.clone();
        let keys = speech_jobs::keys_checked(&p, &project).unwrap();
        let block = &mut project.chapters[1].blocks[0];
        block.active = Some(1);
        block.takes.push(sp::Take { n: 1, key: keys[&block.id].clone(), file: "take.wav".into(), ..Default::default() });
        let dir = speech_jobs::takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("take.wav"), b"ready").unwrap();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let check = |uri: &str| {
            let query = Query::<ExportQuery>::try_from_uri(&uri.parse().unwrap()).unwrap();
            export_check(State(p.clone()), AxPath(pid.clone()), query)
        };
        for (uri, expected) in [
            ("/export-check".to_owned(), json!([{"block":project.chapters[0].blocks[0].id,"state":"pending"}])),
            (format!("/export-check?chapter=%{:02X}{}", id.as_bytes()[0], &id[1..]), json!([])),
        ] {
            let response = check(&uri).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"problems":expected,
                "sources":[{"state":"unknown","kept":false,"count":1}]}));
        }
        for uri in ["/export-check?chapter=", "/export-check?chapter=unknown"] {
            assert_eq!(check(uri).await.status(), StatusCode::BAD_REQUEST);
        }

        let take = dir.join("take.wav");
        std::fs::remove_file(&take).unwrap();
        std::fs::create_dir(&take).unwrap();
        let selected = format!("/export-check?chapter={id}");
        for uri in ["/export-check", selected.as_str()] {
            let response = check(uri).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let error: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(error["error"], "bad_request");
            assert!(error["detail"].as_str().unwrap().contains("take.wav"));
        }
        let other = format!("/export-check?chapter={}", project.chapters[0].id);
        assert_eq!(check(&other).await.status(), StatusCode::OK);
        std::fs::remove_dir(&take).unwrap();
        let missing = check(&selected).await;
        assert_eq!(missing.status(), StatusCode::OK);
        let body = axum::body::to_bytes(missing.into_body(), 4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["problems"],
            json!([{"block": project.chapters[1].blocks[0].id, "state": "missing"}]));
        std::fs::write(&take, b"ready").unwrap();
        let retried = check(&selected).await;
        assert_eq!(retried.status(), StatusCode::OK);
        let body = axum::body::to_bytes(retried.into_body(), 4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["problems"], json!([]));
    }

    #[tokio::test]
    async fn sources_follow_the_approved_take_not_the_new_cast_or_imported_claim() {
        let root = tempfile::tempdir().unwrap();
        let p = test_paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_marked_text("Book", "# Same\nOutside.\n# Same\nPrivateText.\n\nLegacy.", "N");
        let chapter = &mut project.chapters[1];
        let id = chapter.id.clone();
        let dir = speech_jobs::takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, block) in chapter.blocks.iter_mut().enumerate() {
            let file = format!("PrivatePath{i}.wav");
            std::fs::write(dir.join(&file), b"audio").unwrap();
            block.speaker = "NewRole".into();
            block.active = Some(1);
            block.approved_take = Some(1);
            block.review = "approved".into();
            block.takes.push(sp::Take {
                n: 1, key: "old".into(), file, duration: 1.0, voice: "PrivateName".into(),
                engine: "PrivateEngine".into(), source: "synth".into(),
                origin: (i == 0).then(|| sp::TakeOrigin::Rendered {
                    engine: "drama3".into(), model: "drama3".into(), app_version: "1.0.0".into(),
                    weights: sp::WeightOrigin::Unknown, manifest_revisions: vec![],
                    voice: sp::VoiceOrigin::OwnRef { audio_revision: "e".repeat(64) },
                    language: None, direction_digest: None, engine_speed: None,
                    rates: vec![1.0], rate_chars: vec![], fit_stretch: 1.0,
                }),
                ..Default::default()
            });
            block.takes.push(sp::Take {
                n: 2, file: format!("unused{i}.wav"), origin: Some(sp::TakeOrigin::Partial), ..Default::default()
            });
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let query = Query(ExportQuery { chapter: Some(id), ..Default::default() });
        let response = export_check(State(p), AxPath(pid), query).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({
            "problems": [], "sources": [
                {"state":"partial","kept":true,"count":1,"engine":"drama3","model":"drama3",
                    "app_version":"1.0.0","voice_kind":"own_ref","reference_id":"ref-1"},
                {"state":"unknown","kept":true,"count":1}
            ]
        }));
    }

    #[tokio::test]
    async fn scope_query_selects_blocks_and_ranges_with_book_order_qc() {
        let root = tempfile::tempdir().unwrap();
        let p = test_paths(root.path());
        let pid = sp::new_id();
        let project = sp::from_marked_text("Book", "# Intro\nOne.\n# Intro\nTwo.\n# Third\nThree.", "N");
        let ids: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let check = |uri: &str| {
            let query = Query::<ExportQuery>::try_from_uri(&uri.parse().unwrap()).unwrap();
            export_check(State(p.clone()), AxPath(pid.clone()), query)
        };
        let encoded = |scope: &Value| {
            percent_encoding::utf8_percent_encode(&scope.to_string(), percent_encoding::NON_ALPHANUMERIC).to_string()
        };
        for (scope, expected) in [
            (json!({"kind": "blocks", "ids": [ids[2].clone(), ids[0].clone()]}), json!([
                {"block": ids[0].clone(), "state": "pending"},
                {"block": ids[2].clone(), "state": "pending"},
            ])),
            (json!({"kind": "range", "first": ids[1].clone(), "last": ids[2].clone()}), json!([
                {"block": ids[1].clone(), "state": "pending"},
                {"block": ids[2].clone(), "state": "pending"},
            ])),
            (json!({"kind": "range", "first": ids[0].clone(), "last": ids[0].clone()}), json!([
                {"block": ids[0].clone(), "state": "pending"},
            ])),
        ] {
            let response = check(&format!("/export-check?scope={}", encoded(&scope))).await;
            assert_eq!(response.status(), StatusCode::OK, "{scope}");
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"problems": expected, "sources":[]}), "{scope}");
        }
        let project_scope = encoded(&json!({"kind": "project"}));
        let response = check(&format!("/export-check?scope={project_scope}")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(body["problems"].as_array().unwrap().len(), 3);

        let mut invalid = vec![
            "/export-check?scope=".to_string(),
            "/export-check?scope=not-json".to_string(),
            format!("/export-check?scope={}", encoded(&json!({"kind": "blocks", "ids": []}))),
            format!("/export-check?scope={}", encoded(&json!({"kind": "blocks", "ids": [ids[0].clone(), ids[0].clone()]}))),
            format!("/export-check?scope={}", encoded(&json!({"kind": "blocks", "ids": ["unknown"]}))),
            format!("/export-check?scope={}", encoded(&json!({"kind": "blocks", "ids": "bad"}))),
            format!("/export-check?scope={}", encoded(&json!({"kind": "range", "first": ids[2].clone(), "last": ids[0].clone()}))),
            format!("/export-check?scope={}", encoded(&json!({"kind": "range", "first": ids[0].clone()}))),
        ];
        invalid.push(format!(
            "/export-check?chapter={}&scope={}",
            project.chapters[0].id, project_scope,
        ));
        for uri in invalid {
            assert_eq!(check(&uri).await.status(), StatusCode::BAD_REQUEST, "{uri}");
        }
    }
}

/// GET /projects/{pid}/lint — what would go wrong voicing the project, block by block, before voicing it.
pub async fn lint(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(move || crate::speech::load(&p.workspace, &pid).map(|project| speech_jobs::lint(&p, &project))).await);
    match res {
        Ok(Ok(issues)) => Json(json!({ "issues": issues })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
    }
}

/// GET /projects/{pid}/auto-cast — a library voice for each character with no voice in the cast, by its gender, age
/// and the project's language; nothing is changed, the window or the agent puts the voices into the cast.
pub async fn auto_cast(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(
        tokio::task::spawn_blocking(move || {
            crate::speech::load(&p.workspace, &pid).map(|project| {
                let (library, _) = crate::voices::list(&p.voices_dir);
                crate::speech::auto_cast::propose(&project, &library, &t!("speech-narrator"))
            })
        })
        .await,
    );
    match res {
        Ok(Ok(picks)) => Json(json!({ "picks": picks.into_iter().map(|(speaker, voice)| json!({ "speaker": speaker, "voice": voice })).collect::<Vec<_>>() })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
    }
}
