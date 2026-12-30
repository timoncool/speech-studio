use super::{
    jobs, joined, json, paths, refuse, shown, sp,
    AppState, AxPath, IntoResponse, Json, Response, SpeechPaths, State, StatusCode, Value,
};

#[derive(serde::Deserialize)]
pub struct TrackImport {
    paths: Vec<String>,
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    at: Option<f64>,
}

/// POST /projects/{pid}/tracks/import {paths, track?, name?, at?} — sound files and folders of this computer onto a
/// track: copied into the project's `media/`, one after another from `at` (by default after the track's last clip), on
/// the track `track` or a new one named `name` (by default after the folder or the first file).
pub async fn tracks_import(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<TrackImport>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let given: Vec<std::path::PathBuf> = body.paths.iter().map(std::path::PathBuf::from).collect();
        let files = crate::speech::tracks::expand(&given)?;
        let name = body.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| given.first().and_then(|g| if g.is_dir() { g.file_name() } else { g.file_stem() }).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        place_files(&p, &pid, &files, body.track.as_deref(), &name, body.at)
    }))
    .await);
    project_answer(res)
}

/// POST /projects/{pid}/tracks/upload (multipart: file…, track?, name?, at?) — the window's sound files onto a track,
/// as `tracks/import` lays them.
pub async fn tracks_upload(State(st): State<AppState>, AxPath(pid): AxPath<String>, mut multipart: axum::extract::Multipart) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    let tmp = match tempfile::Builder::new().prefix("tracks-upload-").tempdir() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "upload_failed", e.to_string()),
    };
    let (mut files, mut track, mut name, mut at) = (Vec::new(), None, String::new(), None);
    while let Ok(Some(field)) = multipart.next_field().await {
        match field.name().unwrap_or("") {
            "file" => {
                let original = field.file_name().map(|n| n.rsplit(['/', '\\']).next().unwrap_or(n).to_string()).unwrap_or_else(|| "sound.wav".into());
                let bytes = match field.bytes().await {
                    Ok(b) => b,
                    Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
                };
                let dir = tmp.path().join(files.len().to_string());
                if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(&original), &bytes)) {
                    return refuse(StatusCode::INTERNAL_SERVER_ERROR, "upload_failed", e.to_string());
                }
                files.push(dir.join(&original));
            }
            "track" => track = Some(field.text().await.unwrap_or_default()).filter(|t| !t.is_empty()),
            "name" => name = field.text().await.unwrap_or_default(),
            "at" => at = field.text().await.ok().and_then(|t| t.parse::<f64>().ok()),
            _ => {}
        }
    }
    if files.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no_file", t!("tracks-no-files"));
    }
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let _keep = tmp;
        let files = crate::speech::tracks::expand(&files)?;
        let name = if name.trim().is_empty() { files.first().and_then(|f| f.file_stem()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { name };
        place_files(&p, &pid, &files, track.as_deref(), &name, at)
    }))
    .await);
    project_answer(res)
}

/// GET /music/studios — the music studios of this computer, whether each answers now, and the form of its song.
pub async fn music_studios() -> Response {
    match joined(tokio::task::spawn_blocking(crate::integrations::music_studios::list).await) {
        Ok(Ok(list)) => Json(json!({ "studios": list })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "music_failed", e),
        Err(r) => r,
    }
}

#[derive(serde::Deserialize)]
pub struct TrackMusic {
    studio: String,
    #[serde(default)]
    values: serde_json::Map<String, Value>,
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    at: Option<f64>,
}

/// POST /projects/{pid}/tracks/music {studio, values, track?, name?, at?} — music of the book or play made in a music
/// studio (the form of its song from /music/studios) as a job: the song stays in the studio's library, its audio comes
/// into the project's media as a clip on the track `track` or a new one, at `at` (by default after its last clip).
pub async fn tracks_music(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<TrackMusic>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let Some(studio) = crate::integrations::music_studios::studio(&body.studio) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", t!("music-unknown", studio = body.studio.clone()));
    };
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: crate::jobs::JobFn = Box::new(move |progress: crate::jobs::ProgressFn| {
        let step = |msg: String, pct: i64| progress(json!({ "type": "progress", "stage": "music", "msg": msg, "pct": pct }));
        step(t!("music-asking", studio = studio.name), 5);
        let songs = crate::integrations::music_studios::make_song(studio, &body.values, &|said| step(t!("music-making", studio = studio.name, detail = said), 40), &jobs::check_cancelled)?;
        step(t!("music-placing"), 95);
        let files: Vec<std::path::PathBuf> = songs.iter().map(|(audio, _, _)| audio.clone()).collect();
        let mut clips = crate::speech::tracks::clips_of(&p.workspace, &pid2, &files, body.at.unwrap_or(0.0))?;
        for (clip, (_, song, title)) in clips.iter_mut().zip(&songs) {
            clip.label = title.clone();
            clip.source = Some(json!({ "studio": studio.id, "song": song, "values": body.values }));
        }
        let name = body.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| t!("music-track"));
        let track = crate::speech::edit(&p.workspace, &pid2, |project| crate::speech::tracks::place(project, body.track.as_deref(), &name, clips, body.at))??;
        Ok(json!({ "track": track, "songs": songs.iter().map(|(_, song, title)| json!({ "song": song, "title": title })).collect::<Vec<_>>() }))
    });
    match st.jobs.enqueue(crate::jobs::JobMeta::new(crate::jobs::JobKind::Music, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

fn place_files(p: &SpeechPaths, pid: &str, files: &[std::path::PathBuf], track: Option<&str>, name: &str, at: Option<f64>) -> Result<Value, String> {
    crate::speech::load(&p.workspace, pid)?;
    let clips = crate::speech::tracks::clips_of(&p.workspace, pid, files, at.unwrap_or(0.0))?;
    let project = crate::speech::edit(&p.workspace, pid, |project| crate::speech::tracks::place(project, track, name, clips, at).map(|_| project.clone()))??;
    Ok(shown(p, pid, &project))
}

fn project_answer(res: Result<Result<Value, String>, Response>) -> Response {
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_tracks", e),
        Err(r) => r,
    }
}
