use super::{
    jobs, joined, json, paths, refuse, sp, speech_jobs,
    AppState, AxPath, IntoResponse, Json, Response, State, StatusCode, Value,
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

/// POST /projects/{pid}/blocks/{bid}/fragment {from, to, text, expect_text?, expect_take?} — `text` replaces the chars
/// `from..to` (Unicode scalar indices) of the block's text and is voiced again in the block's voice and direction, put in
/// place of the words it replaced in the active take by the word times the check heard; a job. `expect_text`/`expect_take`
/// name the text and active take the window measured the range on: a block changed while the job waited in the queue is
/// refused. An agent that reads the block it passes the range for sends neither.
pub async fn fragment(State(st): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>, Json(body): Json<Value>) -> Response {
    let project = match crate::speech::load(&st.workspace, &pid) {
        Ok(project) => project,
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
    };
    let from = body.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
    let to = body.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
    let phrase = body.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    // a window measures the range on the block it shows and sends the expectations; an agent sends neither, and the range
    // it passes names the block as it is when the request arrives — that block is snapshotted here, before the job waits
    let source = match body.get("expect_text").and_then(Value::as_str) {
        Some(text) => Some(speech_jobs::FragmentSource {
            text: text.to_string(),
            take: body.get("expect_take").and_then(Value::as_u64).map(|n| n as u32),
        }),
        None => project.blocks().find(|b| b.id == bid).map(|b| speech_jobs::FragmentSource { text: b.text.clone(), take: b.active }),
    };
    if to <= from || phrase.trim().is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", t!("speech-fragment-bad-range"));
    }
    let p = paths(&st);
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

pub async fn export_check(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(move || crate::speech::load(&p.workspace, &pid).map(|project| speech_jobs::export_check(&p, &pid, &project))).await);
    match res {
        Ok(Ok(problems)) => Json(json!({ "problems": problems })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::NOT_FOUND, "no_project", e),
        Err(r) => r,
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
