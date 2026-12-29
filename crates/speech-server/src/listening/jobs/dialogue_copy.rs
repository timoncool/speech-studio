use crate::app::PROJECT_CHANGED;
use crate::jobs;
use crate::listening::{
    process::{self, preview, MAX_REV},
    project::{DialoguePair, DialogueTrack},
    storage, ListenProject,
};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const RATE: u32 = 24_000;

fn valid_interval(start: f64, end: f64, rate: u32, frames: u32) -> bool {
    rate == RATE && frames > 0 && start.is_finite() && end.is_finite() && start >= 0.0
        && start < end && ((end - start) * f64::from(rate)).round() == f64::from(frames)
}

fn check_audio(bytes: &[u8], frames: u32) -> Result<(), String> {
    let mut reader = hound::WavReader::new(bytes).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != RATE || reader.duration() != frames {
        return Err("invalid dialogue WAV dimensions".into());
    }
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for sample in reader.samples::<f32>() {
                if !sample.map_err(|e| e.to_string())?.is_finite() {
                    return Err("non-finite dialogue sample".into());
                }
            }
        }
        hound::SampleFormat::Int => {
            for sample in reader.samples::<i32>() {
                sample.map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn adjacent(project: &ListenProject, key: &str, start: f64, end: f64) -> bool {
    let before = project.shown().filter(|l| l.end <= start).max_by(|a, b| a.end.total_cmp(&b.end));
    let after = project.shown().filter(|l| l.start >= end).min_by(|a, b| a.start.total_cmp(&b.start));
    !key.trim().is_empty() && project.speakers.contains_key(key)
        && project.shown().filter(|l| l.start < end && l.end > start)
            .chain(before).chain(after).any(|line| line.speaker == key)
}

pub(in crate::listening) fn prepare(
    root: PathBuf, pid: String, actor: String, rev: u64, id: String,
    order: [usize; 2], speakers: [Option<String>; 2],
) -> Result<jobs::JobFn, String> {
    if rev > MAX_REV || !preview::valid_id(&id) || !matches!(order, [0, 1] | [1, 0]) {
        return Err("invalid dialogue selection".into());
    }
    let lease = preview::resolve(&root, &pid, &id, rev)?;
    let info = &lease.info;
    if info.operation != format!("separate_dialogue:{actor}") || info.project_id != pid || info.rev != rev {
        return Err("wrong preview or owner".into());
    }
    if !valid_interval(info.start, info.end, info.rate, info.frames) || lease.tracks.len() != 2
        || lease.tracks.iter().enumerate().any(|(i, path)| !path.ends_with(format!("{i}.wav")))
    {
        return Err("invalid dialogue preview".into());
    }
    let (project, current) = storage::snapshot(&root, &pid)?;
    if current != rev {
        return Err(PROJECT_CHANGED.into());
    }
    if speakers.iter().flatten().any(|key| !adjacent(&project, key, info.start, info.end)) {
        return Err("invalid dialogue speaker".into());
    }
    Ok(Box::new(move |_| {
        let result = keep(&root, project, &lease.info, speakers,
            |lane| process::dialogue_audio(&root, &pid, &id, order[lane]),
            || {
                let current = preview::resolve(&root, &pid, &id, rev)?;
                if current.tracks != lease.tracks || current.info.operation != lease.info.operation {
                    return Err(PROJECT_CHANGED.into());
                }
                Ok(())
            });
        drop(lease);
        result
    }))
}

fn file_prefix(pid: &str, lane: usize) -> String {
    format!("dialogue-{pid}-{lane}-")
}

fn keep(
    root: &Path, mut project: ListenProject, info: &preview::PreviewInfo, speakers: [Option<String>; 2],
    mut read: impl FnMut(usize) -> Result<Vec<u8>, String>, verify: impl FnOnce() -> Result<(), String>,
) -> Result<Value, String> {
    jobs::check_cancelled()?;
    let id = crate::platform::ids::new_id();
    let staging = tempfile::Builder::new().prefix(".dialogue-").tempdir_in(root).map_err(|e| e.to_string())?;
    let dir = staging.path().join(&id);
    let exports = dir.join("exports");
    fs::create_dir_all(&exports).map_err(|e| e.to_string())?;
    let (mix, verify_mix) = process::copy_mix(root, info, &dir)?;
    project.source = mix.file_name().and_then(|name| name.to_str()).ok_or("invalid source")?.into();
    project.origin = project.name.clone();
    project.key.clear();
    project.created = crate::platform::time::unix_seconds();
    project.speaker_marks_pid.clear();
    project.bind_marks(&id)?;
    let work = root.join(&info.project_id).join("work");
    if work.try_exists().map_err(|e| e.to_string())? {
        process::check_plain(&work, true)?;
    }
    if work.join("play.m4a").try_exists().map_err(|e| e.to_string())? {
        fs::create_dir(dir.join("work")).map_err(|e| e.to_string())?;
        crate::audio::media::encode_preview_aac(&mix, &dir.join("work/play.m4a"))?;
    }
    let mut write = |lane| -> Result<DialogueTrack, String> {
        jobs::check_cancelled()?;
        let bytes = read(lane)?;
        check_audio(&bytes, info.frames)?;
        let file = format!("{}{}.wav", file_prefix(&id, lane), blake3::hash(&bytes).to_hex());
        crate::platform::fs::write_atomic(&exports.join(&file), &bytes)?;
        Ok(DialogueTrack { lane, file, frames: info.frames })
    };
    let pair = DialoguePair {
        start: info.start, end: info.end, rate: info.rate, speakers, tracks: [write(0)?, write(1)?],
    };
    let result = json!({"project_id":id,"start":pair.start,"end":pair.end,"rate":pair.rate,
        "speakers":pair.speakers,"dialogue_pair":pair});
    project.dialogue_pair = Some(pair);
    storage::save_exact(staging.path(), &id, 0, &project)?;
    verify_mix()?;
    verify()?;
    let target = root.join(&id);
    let mut published = Ok(());
    jobs::current().ok_or("dialogue keep requires a job")?.commit_preview(|| {
        published = fs::rename(&dir, &target).map_err(|e| e.to_string());
    })?;
    published?;
    Ok(result)
}

pub(in crate::listening) fn check_pair(root: &Path, pid: &str, project: &ListenProject) -> Result<(), String> {
    let Some(pair) = &project.dialogue_pair else { return Ok(()) };
    let dir = root.join(pid);
    process::check_plain(root, true)?;
    process::check_plain(&dir, true)?;
    process::check_plain(&dir.join("project.json"), false)?;
    let exports = dir.join("exports");
    process::check_plain(&exports, true)?;
    let frames = pair.tracks[0].frames;
    if !valid_interval(pair.start, pair.end, pair.rate, frames)
        || (project.duration > 0.0 && pair.end > project.duration)
    {
        return Err("invalid dialogue interval".into());
    }
    for (index, track) in pair.tracks.iter().enumerate() {
        let prefix = file_prefix(pid, index);
        track.file.strip_prefix(&prefix).and_then(|s| s.strip_suffix(".wav"))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or("invalid dialogue filename")?;
        if track.lane != index || track.frames != frames {
            return Err("invalid dialogue track".into());
        }
        let path = exports.join(&track.file);
        process::check_plain(&path, false)?;
        let reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
        if reader.duration() != frames || reader.spec().sample_rate != RATE || reader.spec().channels != 1 {
            return Err("invalid dialogue WAV dimensions".into());
        }
    }
    Ok(())
}

pub(in crate::listening) fn lane_file(root: &Path, pid: &str, lane: usize) -> Result<String, String> {
    if !crate::platform::workspace::is_pid(pid) {
        return Err("invalid project".into());
    }
    let dir = root.join(pid);
    process::check_plain(root, true)?;
    process::check_plain(&dir, true)?;
    process::check_plain(&dir.join("project.json"), false)?;
    let project = storage::load(root, pid)?;
    check_pair(root, pid, &project)?;
    let pair = project.dialogue_pair.ok_or("missing dialogue pair")?;
    for track in &pair.tracks {
        let mut file = fs::File::open(dir.join("exports").join(&track.file)).map_err(|e| e.to_string())?;
        let mut hasher = blake3::Hasher::new();
        std::io::copy(&mut file, &mut hasher).map_err(|e| e.to_string())?;
        let expected = format!("{}{}.wav", file_prefix(pid, track.lane), hasher.finalize().to_hex());
        if track.file != expected {
            return Err("changed dialogue WAV".into());
        }
    }
    Ok(pair.tracks.get(lane).ok_or("invalid lane")?.file.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::wavio;
    use crate::AppState;
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    const PID: &str = "recording1";
    const WINDOW: &str = "f54c9bb0-6389-4dc0-bc1f-282ab37d334a";
    const ORIGIN: &str = "http://tauri.localhost";

    fn fixture(ws: &Path) -> preview::PreviewInfo {
        let mut project = ListenProject::new("Interview", "source.wav", "mic");
        project.duration = 1.0;
        project.speakers = [("a".into(), "Lee".into()), ("b".into(), "Jo".into()), ("c".into(), "Ann".into())].into();
        project.lines = serde_json::from_value(json!([
            {"id":"l0","speaker":"a","text":"first","start":0.0,"end":0.25},
            {"id":"l1","speaker":"b","text":"second","start":0.75,"end":1.0}
        ])).unwrap();
        storage::save(ws, PID, &project).unwrap();
        let dir = ws.join(PID);
        fs::create_dir(dir.join("exports")).unwrap();
        fs::write(dir.join("exports/previous.txt"), b"not audio").unwrap();
        let mut mix = vec![0.0; 24000];
        for (i, sample) in mix[6000..18000].iter_mut().enumerate() {
            *sample = tone(i, 0) + tone(i, 1);
        }
        wavio::write_mono_f32(&dir.join("source.wav"), &mix, RATE).unwrap();
        preview::PreviewInfo {
            operation: format!("separate_dialogue:window:{WINDOW}"), project_id: PID.into(),
            rev: storage::snapshot(ws, PID).unwrap().1, start: 0.25, end: 0.75,
            rate: RATE, frames: 12000, expires_at_ms: 0,
        }
    }

    fn tone(i: usize, side: usize) -> f32 {
        let hz = [300.0, 800.0][side];
        0.25 * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin()
    }

    fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(tree(&path));
                files.insert(path, vec![]);
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        files
    }

    async fn publish(ws: &Path, info: &preview::PreviewInfo) -> (String, [Vec<u8>; 2]) {
        let dir = tempfile::tempdir().unwrap();
        let tracks = [0, 1].map(|side| {
            let samples: Vec<_> = (0..12000).map(|i| tone(i, side)).collect();
            let path = dir.path().join(format!("{side}.wav"));
            wavio::write_mono_f32(&path, &samples, RATE).unwrap();
            fs::read(path).unwrap()
        });
        assert_ne!(tracks[0], tracks[1]);
        let queue = jobs::JobQueue::new();
        let root = ws.to_owned();
        let info = info.clone();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let job = queue.enqueue(meta, Box::new(move |_| process::publish_pair(&root, info, dir))).await.unwrap();
        let done = queue.wait(&job, 10).await.unwrap();
        assert_eq!(done["status"], "done", "{done}");
        (done["result"]["preview_id"].as_str().unwrap().into(), tracks)
    }

    async fn post(router: &axum::Router, body: &Value, windows: &[&str], origins: &[&str], agent: bool, status: StatusCode) -> Value {
        let mut req = Request::post(format!("/listen/{PID}/process"))
            .header("host", "127.0.0.1:8797").header("content-type", "application/json");
        for window in windows {
            req = req.header("x-speech-window", *window);
        }
        for origin in origins {
            req = req.header("origin", *origin);
        }
        if agent {
            req = req.header("x-speech-agent", "1");
        }
        let response = router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        assert_eq!(parts.status, status, "{bytes:?}");
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn fetch(router: &axum::Router, path: &str, range: bool, status: StatusCode) -> Vec<u8> {
        let mut req = Request::get(path).header("host", "127.0.0.1:8797").header("x-speech-window", WINDOW);
        if range {
            req = req.header("range", "bytes=80-119");
        }
        let response = router.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), status, "{path}");
        to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec()
    }

    #[test]
    fn window_owner_and_persistent_lanes() {
        if !crate::mcp::isolated_test("listening::jobs::dialogue_copy::tests::window_owner_and_persistent_lanes") {
            return;
        }
        for order in [[0usize, 1], [1, 0]] {
            let root = tempfile::tempdir().unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (preview_id, tracks, result, original, fixture_info) = runtime.block_on(async {
                let state = AppState::new(root.path());
                let ws = &state.workspace;
                let info = fixture(ws);
                let rev = info.rev;
                let router = crate::app::build_router(state.clone());
                let (id, tracks) = publish(ws, &info).await;
                let body = json!({"operation":"dialogue_keep","rev":rev,"preview_id":id,"order":order,"speakers":["a",null]});
                let original = tree(&ws.join(PID));
                let before = tree(ws);
                for (windows, origins, agent) in [
                    (vec![WINDOW], vec![ORIGIN], true),
                    (vec![WINDOW], vec![], false),
                    (vec![WINDOW], vec!["https://example.org"], false),
                    (vec![], vec![ORIGIN], false),
                    (vec![WINDOW, WINDOW], vec![ORIGIN], false),
                    (vec![WINDOW], vec![ORIGIN, ORIGIN], false),
                    (vec!["650fd277-beca-4bb1-94ff-cf15a138a71d"], vec![ORIGIN], false),
                ] {
                    post(&router, &body, &windows, &origins, agent, StatusCode::FORBIDDEN).await;
                    assert!(state.jobs.list(None).await.is_empty());
                    assert!(preview::resolve(ws, PID, &id, rev).is_ok());
                    assert_eq!(storage::snapshot(ws, PID).unwrap().1, rev);
                    assert_eq!(tree(ws), before);
                }
                for (key, value, status) in [
                    ("order", json!([1,1]), StatusCode::BAD_REQUEST),
                    ("speakers", json!(["a","c"]), StatusCode::BAD_REQUEST),
                    ("file", json!("source.wav"), StatusCode::BAD_REQUEST),
                    ("rev", json!(rev+1), StatusCode::CONFLICT),
                ] {
                    let mut bad = body.clone();
                    bad[key] = value;
                    post(&router, &bad, &[WINDOW], &[ORIGIN], false, status).await;
                }
                assert!(preview::resolve(ws, "recording2", &id, rev).is_err());
                let req = Request::get(format!("/listen/{PID}/process/{id}/1"))
                    .header("host", "127.0.0.1:8797").header("x-speech-agent", "1")
                    .body(Body::empty()).unwrap();
                let audio = router.clone().oneshot(req).await.unwrap();
                assert_eq!(audio.status(), StatusCode::OK);
                assert_eq!(to_bytes(audio.into_body(), usize::MAX).await.unwrap().as_ref(), tracks[1].as_slice());
                assert!(state.jobs.list(None).await.is_empty());
                let started = post(&router, &body, &[WINDOW], &[ORIGIN], false, StatusCode::OK).await;
                let job = started["job_id"].as_str().unwrap();
                assert_eq!(started, json!({"job_id":job}));
                let done = state.jobs.wait(job, 10).await.unwrap();
                assert_eq!(done["status"], "done", "{done}");
                assert_eq!(state.jobs.list(None).await.len(), 1);
                assert_eq!(tree(&ws.join(PID)), original);
                assert_eq!(storage::snapshot(ws, PID).unwrap().1, rev);
                let projects: Vec<_> = fs::read_dir(ws).unwrap().map(|entry| entry.unwrap().path())
                    .filter(|path| path.join("project.json").is_file()).collect();
                assert_eq!(projects.len(), 2);
                assert!(!fs::read_dir(ws).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with(".dialogue-")));
                (id, tracks, done["result"].clone(), original, info)
            });
            // Dropping the publishing runtime drops the TTL cleanup task and the preview registry entry.
            drop(runtime);
            let rev = fixture_info.rev;
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
                let state = AppState::new(root.path());
                let ws = &state.workspace;
                assert_eq!(preview::resolve(ws, PID, &preview_id, rev).err().unwrap(), "expired");
                let router = crate::app::build_router(state.clone());
                let expired = json!({"operation":"dialogue_keep","rev":rev,"preview_id":preview_id,"order":order,"speakers":[null,null]});
                post(&router, &expired, &[WINDOW], &[ORIGIN], false, StatusCode::GONE).await;
                let pid = result["project_id"].as_str().unwrap();
                assert_ne!(pid, PID);
                let path = format!("/listen/{pid}");
                let mut opened: Value = serde_json::from_slice(&fetch(&router, &path, false, StatusCode::OK).await).unwrap();
                let pair = &result["dialogue_pair"];
                assert_eq!(&opened["dialogue_pair"], pair);
                assert_eq!(opened["lines"][0]["text"], "first");
                assert_eq!(pair["speakers"], json!(["a",null]));
                for key in ["start", "end", "rate", "speakers"] {
                    assert_eq!(result[key], pair[key]);
                }
                assert_eq!((pair["start"].as_f64(), pair["end"].as_f64()), (Some(0.25), Some(0.75)));
                assert_eq!(pair["rate"], RATE);
                let mix = fs::read(ws.join(PID).join("source.wav")).unwrap();
                assert_eq!(fetch(&router, &format!("{path}/audio"), false, StatusCode::OK).await, mix);
                let exports = ws.join(pid).join("exports");
                assert_eq!(fs::read_dir(&exports).unwrap().count(), 2);
                for (lane, index) in order.into_iter().enumerate() {
                    let track = &pair["tracks"][lane];
                    let file = track["file"].as_str().unwrap();
                    assert_eq!(track, &json!({"lane":lane,"file":file,"frames":12000}));
                    assert!(!file.contains(['/', '\\', ':']) && file.ends_with(".wav") && !file.contains(&preview_id));
                    let expected = &tracks[index];
                    assert_ne!(&mix, expected);
                    let wav = hound::WavReader::open(exports.join(file)).unwrap();
                    assert_eq!((wav.spec().sample_rate, wav.spec().channels, wav.duration()), (RATE, 1, 12000));
                    for url in [format!("{path}/audio?lane={lane}"), format!("/projects/{pid}/exports/{file}")] {
                        let bytes = fetch(&router, &url, false, StatusCode::OK).await;
                        assert_eq!(blake3::hash(&bytes), blake3::hash(expected));
                        assert_eq!(&bytes, expected);
                        assert_eq!(fetch(&router, &url, true, StatusCode::PARTIAL_CONTENT).await, expected[80..120]);
                    }
                }
                opened["lines"][0]["text"] = json!("edited");
                for forged in [false, true] {
                    let mut edit = opened.clone();
                    if forged {
                        edit["dialogue_pair"]["tracks"][0]["file"] = json!("../other.wav");
                    }
                    let req = Request::put(path.as_str()).header("host", "127.0.0.1:8797").header("x-speech-window", WINDOW)
                        .header("content-type", "application/json").header("x-project-rev", if forged { 2 } else { 1 })
                        .body(Body::from(edit.to_string())).unwrap();
                    let response = router.clone().oneshot(req).await.unwrap();
                    assert_eq!(response.status(), if forged { StatusCode::BAD_REQUEST } else { StatusCode::OK });
                    let (saved, revision) = storage::snapshot(ws, pid).unwrap();
                    assert_eq!(revision, 2);
                    assert_eq!(json!(saved), opened);
                }
                fs::remove_file(exports.join(pair["tracks"][1]["file"].as_str().unwrap())).unwrap();
                fetch(&router, &format!("{path}/audio?lane=0"), false, StatusCode::NOT_FOUND).await;
                assert_eq!(tree(&ws.join(PID)), original);
                assert_eq!(storage::snapshot(ws, PID).unwrap().1, rev);
                let (new_id, _) = publish(ws, &fixture_info).await;
                let mut stale = expired.clone();
                stale["preview_id"] = json!(new_id);
                fs::write(ws.join(PID).join("source.wav"), b"changed").unwrap();
                post(&router, &stale, &[WINDOW], &[ORIGIN], false, StatusCode::CONFLICT).await;
                assert!(state.jobs.list(None).await.is_empty());
            });
        }
    }

    #[tokio::test]
    async fn failed_second_track_and_cancelled_commit_leave_no_draft() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let info = fixture(ws);
        let (id, tracks) = publish(ws, &info).await;
        let lease = preview::resolve(ws, PID, &id, info.rev).unwrap();
        let (project, revision) = storage::snapshot(ws, PID).unwrap();
        let before = tree(ws);
        let error = keep(ws, project.clone(), &info, [None, None], |lane| {
            if lane == 1 { Err("interrupted".into()) } else { Ok(tracks[lane].clone()) }
        }, || panic!("published partial pair")).unwrap_err();
        assert_eq!(error, "interrupted");
        assert_eq!(tree(ws), before);
        fs::write(&lease.tracks[1], &tracks[0]).unwrap();
        assert!(preview::resolve(ws, PID, &id, revision).is_err());
        assert!(check_audio(&tracks[0], 11999).is_err());
        assert!(check_audio(&tracks[0][..100], 12000).is_err());
        let queue = jobs::JobQueue::new();
        let (ready, staged) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let workspace = ws.to_owned();
        let job = queue.enqueue(meta, Box::new(move |_| {
            keep(&workspace, project, &info, [None, None], |lane| Ok(tracks[lane].clone()), || {
                ready.send(()).unwrap();
                wait.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
                Ok(())
            })
        })).await.unwrap();
        staged.await.unwrap();
        queue.cancel(&job).await.unwrap();
        release.send(()).unwrap();
        assert_eq!(queue.wait(&job, 10).await.unwrap()["status"], "cancelled");
        assert_eq!(tree(ws), before);
        assert_eq!(storage::snapshot(ws, PID).unwrap().1, revision);
    }
}
