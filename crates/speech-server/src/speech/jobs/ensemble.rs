use super::*;
use crate::speech::review_montage::{digest, Inputs};
use axum::{http::StatusCode, response::Response, Json};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    snapshot: String,
    audition: Audition,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Audition {
    stage: Stage,
    scenes: Vec<Scene>,
    cast: BTreeMap<String, String>,
    #[serde(default)]
    preview_text: BTreeMap<String, String>,
    plan_id: Option<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Stage { Plan, Render }

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    chapter_id: String,
    block_ids: Vec<String>,
}

struct Plan {
    project: SpeechProject,
    entries: Vec<crate::text::pron_dict::Entry>,
    files: BTreeMap<String, String>,
    snapshots: BTreeMap<String, JobSnapshot>,
    response: Value,
}

fn selection(project: &mut SpeechProject, request: &Audition) -> Result<(), &'static str> {
    if request.scenes.is_empty() {
        return Err("empty_scenes");
    }
    let mut selected = HashSet::new();
    let mut previous = None;
    for scene in &request.scenes {
        let (index, chapter) = project.chapters.iter().enumerate()
            .find(|(_, chapter)| chapter.id == scene.chapter_id).ok_or("unknown_chapter")?;
        let first = scene.block_ids.first().ok_or("empty_scene")?;
        let start = chapter.blocks.iter().position(|b| b.id == *first).ok_or("wrong_chapter")?;
        if previous.is_some_and(|end| (index, start) < end) {
            return Err("scene_order");
        }
        let end = start + scene.block_ids.len();
        let blocks = chapter.blocks.get(start..end).ok_or("scene_range")?;
        for (block, id) in blocks.iter().zip(&scene.block_ids) {
            if block.hidden || block.id != *id || !selected.insert(id) {
                return Err("scene_order");
            }
        }
        previous = Some((index, end));
    }
    for (role, voice) in &request.cast {
        if !project.blocks().any(|b| b.speaker == *role) || !sp::recording_file(voice) || voice.trim().is_empty() {
            return Err("invalid_cast");
        }
        project.cast.insert(role.clone(), voice.clone());
    }
    for (id, text) in &request.preview_text {
        if !selected.contains(id) || text.contains(['<', '>', '[', ']', '\0']) || sp::says_nothing(text) {
            return Err("invalid_preview_text");
        }
        project.block_mut(id).ok_or("unknown_block")?.text.clone_from(text);
    }
    Ok(())
}

// Ordinary random takes use the wall clock. A preview must keep its draw
// across planning, queue admission and publication.
fn preview_seed(project: &SpeechProject, block: &Block) -> u64 {
    let params = take_params(project.params_of(block), 1);
    if params.seed_mode != "random" {
        return params.seed;
    }
    let hash = blake3::hash(block.id.as_bytes());
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes")) % tts_host::SEED_RANGE
}

fn audio_key(
    batch: &mut KeyBatch<'_>, pid: &str, block: &Block, voice: Option<&str>,
    assigned: Option<&String>, entries: &[crate::text::pron_dict::Entry],
) -> Result<(String, Option<JobSnapshot>), &'static str> {
    let (p, project) = (batch.paths, batch.project);
    let engine = project.engine_of(block);
    if crate::engines::is_cloud(engine) {
        return Err("paid_engine");
    }
    let manifest = crate::engines::get(engine).ok_or("unknown_engine")?;
    if sp::says_nothing(&block.text) {
        return Err("silent");
    }
    if assigned.is_some_and(|name| Some(name.as_str()) != voice) {
        return Err("voice_overridden");
    }
    let preset = render_preset(project, block);
    let explicit = sp::comparison_replaces_reference(project, block);
    let own = block.own_ref.as_ref().filter(|r| !explicit && preset.is_none() && !r.file.is_empty());
    let limit = reference_limit_for(p, engine);
    let continued = batch.sources.get(block.id.as_str()).copied().filter(|(_, take)| {
        !explicit && preset.is_none() && own.is_none() && manifest.continuation
            && take.duration > 0.5 && take.duration <= limit + 0.5
    });
    if assigned.is_some() && own.is_some() {
        return Err("own_reference");
    }
    let evidence = if let Some(reference) = own {
        let path = recording_path(&p.workspace.join(pid).join("refs"), &reference.file).map_err(|_| "missing_reference")?;
        json!([reference, crate::voices::audio_revision(&path).map_err(|_| "missing_reference")?])
    } else if let Some((source, take)) = continued {
        let path = recording_path(&takes_dir(p, pid), &take.file).map_err(|_| "missing_continuation")?;
        let words = take_transcript(p, project, source, take, entries).map_err(|_| "invalid_continuation")?;
        json!([source.text, words, crate::voices::audio_revision(&path).map_err(|_| "missing_continuation")?])
    } else if let Some(name) = preset {
        json!(name)
    } else if let Some(name) = voice {
        if manifest.clone == "none" {
            return Err("not_preset");
        }
        let path = crate::voices::lookup_audio(&p.voices_dir, name).map_err(|_| "invalid_voice")?
            .ok_or("missing_voice")?;
        if engine != VOXCPM && crate::voices::read_transcript(&p.voices_dir, name).is_none_or(|s| s.trim().is_empty()) {
            return Err("missing_transcript");
        }
        json!(crate::voices::audio_revision(&path).map_err(|_| "invalid_voice")?)
    } else {
        if matches!(engine, VOXCPM | crate::engines::models::DRAMA_TTS | crate::engines::qwen_tts::ENGINE_STRESS) {
            return Err("missing_voice");
        }
        Value::Null
    };
    if continued.is_none() {
        batch.sources.remove(block.id.as_str());
    }
    let (identity, snapshot) = batch.attempt_identity(block);
    let snapshot = snapshot.map_err(|_| "model_unavailable")?;
    let timing = cue_slot(project, block).map(|(slot, free, _)| {
        json!([slot.target, slot.cap, free, project.settings.lead_into_silence])
    });
    let key = digest(&json!(["ensemble-v1", identity.into_render(), engine, voice, evidence,
        block.text, block.direction, project.lang_of(block), project.params_of(block),
        preview_seed(project, block), timing, block.pause_ms, block.cut_previous]));
    Ok((key, snapshot))
}

fn plan(
    p: &SpeechPaths, pid: &str, mut project: SpeechProject, revision: u64,
    request: &Request, unavailable: &HashSet<&str>,
) -> Result<Plan, &'static str> {
    let audition = &request.audition;
    selection(&mut project, audition)?;
    let mut batch = KeyBatch::new(p, &project).map_err(|_| "dictionary_unavailable")?;
    let entries: Vec<_> = batch.compiled.slots.iter().map(|s| s.entry.clone()).collect();
    let blocks: BTreeMap<_, _> = project.blocks().map(|b| (&b.id, b)).collect();
    let mut scenes = Vec::new();
    let mut files = BTreeMap::new();
    let mut snapshots = BTreeMap::new();
    let mut missing = 0;
    for scene in &audition.scenes {
        let mut items = Vec::new();
        for id in &scene.block_ids {
            let block = blocks[id];
            let engine = project.engine_of(block);
            let voice = if crate::engines::is_cloud(engine) {
                None
            } else {
                effective_voice(p, &project, block).map_err(|_| "invalid_voice")?
                    .or_else(|| render_preset(&project, block))
            };
            let mut item = json!({"block_id":id, "voice":voice, "hit":false});
            let key = if unavailable.contains(engine) && !crate::engines::is_cloud(engine) {
                Err("model_unavailable")
            } else {
                audio_key(&mut batch, pid, block, voice.as_deref(), audition.cast.get(&block.speaker), &entries)
            };
            match key {
                Ok((key, snapshot)) => {
                    if let Some(snapshot) = snapshot {
                        snapshots.insert(id.clone(), snapshot);
                    }
                    let file = format!("{key}.flac");
                    let path = p.workspace.join(pid).join("tries").join(&file);
                    match path.symlink_metadata() {
                        Ok(meta) if meta.is_file() && meta.len() > 0 => item["hit"] = json!(true),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        _ => return Err("invalid_cache"),
                    }
                    files.insert(id.clone(), file);
                }
                Err(reason) => item["reason"] = json!(reason),
            }
            if item["hit"] != true {
                missing += 1;
            }
            items.push(item);
        }
        scenes.push(json!({"chapter_id":scene.chapter_id, "items":items}));
    }
    let plan_id = digest(&json!([pid, revision, request.snapshot, scenes, files, audition.cast, audition.preview_text]));
    let response = json!({"plan_id":plan_id, "scenes":scenes, "missing":missing, "paid":false});
    drop(batch);
    Ok(Plan { project, entries, files, snapshots, response })
}

fn current(p: &SpeechPaths, pid: &str, request: &Request) -> Result<Plan, &'static str> {
    if !sp::is_pid(pid) {
        return Err("invalid_pid");
    }
    let dir = p.workspace.join(pid);
    let revision = crate::app::project_revision_at(&dir).map_err(|_| "snapshot_changed")?;
    let inputs = Inputs::read(p, pid).map_err(|_| "snapshot_changed")?;
    if inputs.snapshot != request.snapshot {
        return Err("snapshot_changed");
    }
    let unavailable = crate::engines::for_window_at(&p.repo_root, &p.models_root).into_iter()
        .filter(|e| e.unavailable.is_some()).map(|e| e.id).collect();
    let result = plan(p, pid, inputs.project, revision, request, &unavailable)?;
    if crate::app::project_revision_at(&dir).ok() != Some(revision) {
        return Err("snapshot_changed");
    }
    if request.audition.stage == Stage::Render {
        if request.audition.plan_id.as_deref() != result.response["plan_id"].as_str() {
            return Err("plan_changed");
        }
        if result.files.len() != request.audition.scenes.iter().map(|s| s.block_ids.len()).sum::<usize>() {
            return Err("unavailable");
        }
    }
    Ok(result)
}

fn assemble(
    p: &SpeechPaths, pid: &str, mut plan: Plan,
    mut generate: impl FnMut(&SpeechProject, &Block, &[crate::text::pron_dict::Entry], Option<&JobSnapshot>) -> Result<Vec<f32>, String>,
    check: impl Fn() -> Result<(), String>, verify: impl FnOnce() -> Result<(), String>,
) -> Result<Value, String> {
    let dir = p.workspace.join(pid).join("tries");
    let blocks: BTreeMap<_, _> = plan.project.blocks().map(|b| (b.id.as_str(), b)).collect();
    let mut staged = Vec::new();
    for scene in plan.response["scenes"].as_array_mut().expect("planned scenes") {
        for item in scene["items"].as_array_mut().expect("planned items") {
            check()?;
            let id = item["block_id"].as_str().expect("planned block");
            let file = plan.files.get(id).ok_or("unavailable")?;
            if item["hit"] != true {
                let block = blocks[id];
                let _seed = ScopedSeed::enter(&Scope {
                    seed: Some(preview_seed(&plan.project, block)), ..Default::default()
                });
                let samples = generate(&plan.project, block, &plan.entries, plan.snapshots.get(id))?;
                check()?;
                if samples.is_empty() {
                    return Err("empty_audio".into());
                }
                std::fs::create_dir_all(&dir).map_err(|_| "cache_directory")?;
                let temp = tempfile::Builder::new().suffix(".flac").tempfile_in(&dir)
                    .map_err(|_| "cache_create")?.into_temp_path();
                write_flac(&samples, &temp).map_err(|_| "cache_encode")?;
                staged.push((temp, dir.join(file)));
            }
            item["file"] = json!(file);
        }
    }
    verify()?;
    check()?;
    for (temp, path) in staged {
        temp.persist_noclobber(path).map_err(|_| "cache_publish")?;
    }
    Ok(plan.response)
}

fn validate(request: &Request, by_agent: bool) -> Result<(), &'static str> {
    if by_agent {
        return Err("manual_only");
    }
    if (request.audition.stage == Stage::Render) != request.audition.plan_id.is_some() {
        return Err("invalid_plan_id");
    }
    Ok(())
}

pub(in crate::speech) async fn audition(
    state: &crate::AppState, pid: String, headers: &axum::http::HeaderMap, request: Request,
) -> Result<Json<Value>, Response> {
    let invalid = |reason| crate::app::refuse(StatusCode::BAD_REQUEST, "invalid_audition", reason);
    validate(&request, crate::app::agent::by_agent(headers)).map_err(invalid)?;
    let p = crate::speech::api::paths(state);
    let planning = tokio::task::spawn_blocking(move || {
        current(&p, &pid, &request).map(|plan| (p, pid, request, plan.response))
    }).await;
    let (p, pid, request, response) = match planning {
        Ok(Ok(ready)) => ready,
        Ok(Err(reason @ ("snapshot_changed" | "plan_changed"))) => {
            return Err(crate::app::refuse(StatusCode::CONFLICT, reason, "plan again"));
        }
        Ok(Err(reason)) => return Err(invalid(reason)),
        Err(_) => return Err(crate::app::refuse(StatusCode::INTERNAL_SERVER_ERROR, "plan_failed", "audition")),
    };
    if request.audition.stage == Stage::Plan {
        return Ok(Json(response));
    }
    let meta = crate::jobs::JobMeta::new(crate::jobs::JobKind::Synth, Some(&pid));
    let job: crate::jobs::JobFn = Box::new(move |progress| {
        let _references = take_origin::ReferenceJob::default();
        let plan = current(&p, &pid, &request)?;
        assemble(&p, &pid, plan, |project, block, entries, snapshot| {
            progress(json!({"type":"progress","stage":"speech_synth","block":block.id}));
            let (samples, _, take) = synth_local(&p, &pid, project, block, 1, entries, None, snapshot)
                .map_err(|_| "audition_synthesis_failed")?;
            if let Some(selected) = snapshot {
                selected.verify(project.engine_of(block), render_preset(project, block), &take.engine)
                    .map_err(|_| "model_changed")?;
            }
            Ok(samples)
        }, crate::jobs::check_cancelled, || {
            current(&p, &pid, &request)?;
            Ok(())
        })
    });
    let job_id = state.jobs.enqueue(meta, job).await.map_err(crate::app::enqueue_error)?;
    Ok(Json(json!({"job_id":job_id})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    fn fixture(root: &Path) -> (SpeechPaths, String, SpeechProject, Request) {
        let paths = SpeechPaths {
            repo_root: root.into(), workspace: root.join("workspace"),
            voices_dir: root.join("voices"), models_root: root.join("models"),
        };
        let pid = sp::new_id();
        let mut book = sp::from_lines("Play", "Замок.\nAlice.\nWait.\nHello.", "Narrator");
        let tail = book.chapters[0].blocks.split_off(2);
        book.chapters.push(sp::Chapter { id: sp::new_id(), title: "Two".into(), blocks: tail });
        book.settings.auto_stress = false;
        book.settings.one_voice = false;
        book.settings.continuation = false;
        book.settings.engine = crate::engines::supertonic::ENGINE.into();
        let engine = crate::engines::get(&book.settings.engine).unwrap();
        for (block, role) in book.chapters.iter_mut().flat_map(|c| &mut c.blocks).zip(["Narrator","A","B","C"]) {
            block.speaker = role.into();
            book.cast.insert(role.into(), engine.presets[0].id.into());
        }
        let first = &mut book.chapters[0].blocks[0];
        first.active = Some(1);
        first.review = "approved".into();
        first.approved_take = Some(1);
        first.takes.push(Take {
            n: 1, file: "kept.flac".into(), duration: 1.0, text: first.text.clone(),
            spoken_text: Some(first.text.clone()), ..Default::default()
        });
        let takes = takes_dir(&paths, &pid);
        fs::create_dir_all(&takes).unwrap();
        fs::write(takes.join("kept.flac"), b"approved").unwrap();
        let scenes: Vec<_> = book.chapters.iter().map(|c| Scene {
            chapter_id: c.id.clone(), block_ids: c.blocks.iter().map(|b| b.id.clone()).collect(),
        }).collect();
        let request = serde_json::from_value(json!({"snapshot":"test","audition":{"stage":"plan","cast":{},"scenes":scenes}})).unwrap();
        (paths, pid, book, request)
    }

    #[test]
    fn cached_partners_and_private_text_keep_the_approved_book_intact() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, book, mut request) = fixture(root.path());
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let path = crate::speech::project_path(&p.workspace, &pid);
        let before = fs::read(&path).unwrap();
        let prepare = |book: &SpeechProject, request: &Request| plan(&p, &pid, book.clone(), 1, request, &HashSet::new()).unwrap();
        let first = prepare(&book, &request);
        assert_eq!(first.response["missing"], 4, "{}", first.response);
        let dir = p.workspace.join(&pid).join("tries");
        assert!(!dir.exists());
        let count = Cell::new(0);
        let render = |plan| assemble(&p, &pid, plan, |project, block, _, _| {
            assert_eq!(REPEAT_SEED.get(), Some(preview_seed(project, block)));
            count.set(count.get() + 1);
            Ok(vec![0.1; 4800])
        }, || Ok(()), || Ok(())).unwrap();
        let result = render(first);
        for (scene, expected) in result["scenes"].as_array().unwrap().iter().zip(&request.audition.scenes) {
            for (item, id) in scene["items"].as_array().unwrap().iter().zip(&expected.block_ids) {
                assert_eq!(item["block_id"], id.as_str());
                assert!(fs::read(dir.join(item["file"].as_str().unwrap())).unwrap().starts_with(b"fLaC"));
            }
        }
        let second = prepare(&book, &request);
        assert_eq!(second.response["missing"], 0);
        render(second);
        assert_eq!(count.get(), 4);
        let engine = crate::engines::get(&book.settings.engine).unwrap();
        request.audition.cast.insert("A".into(), engine.presets[1].id.into());
        let recast = prepare(&book, &request);
        assert_eq!(recast.response["missing"], 1);
        render(recast);
        assert_eq!(count.get(), 5);
        request.audition.cast.clear();
        let mut seeded = book.clone();
        let mut params = seeded.settings.params.clone();
        params.seed_mode = "fixed".into();
        params.seed = (params.seed + 1) % tts_host::SEED_RANGE;
        seeded.chapters[1].blocks[1].params = Some(params);
        assert_eq!(prepare(&seeded, &request).response["missing"], 1);
        let id = book.chapters[0].blocks[1].id.clone();
        request.audition.preview_text.insert(id, "Secret replacement".into());
        let edit = prepare(&book, &request);
        assert_eq!(edit.response["missing"], 1);
        assert!(!edit.response.to_string().contains("Secret"));
        request.audition.preview_text.clear();
        let mut dictionary = book.clone();
        dictionary.dictionary.push(crate::text::pron_dict::Entry {
            id: "name".into(), find: "Alice".into(), say: "Alis".into(), enabled: true, ..Default::default()
        });
        assert_eq!(prepare(&dictionary, &request).response["missing"], 1);
        assert_eq!(fs::read(path).unwrap(), before);
        assert_eq!(fs::read(takes_dir(&p, &pid).join("kept.flac")).unwrap(), b"approved");
    }

    #[tokio::test]
    async fn verify29_cast() {
        use axum::body::{Body, to_bytes};
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = crate::speech::api::paths(&state);
        let app = crate::build_router(state);
        let (_, pid, book, request) = fixture(root.path());
        let takes = takes_dir(&p, &pid);
        let kept = takes.join("kept.flac");
        write_flac(&vec![0.1; SR as usize], &kept).unwrap();
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let path = crate::speech::project_path(&p.workspace, &pid);
        let before = fs::read(&path).unwrap();
        let audio = fs::read(&kept).unwrap();
        let post = |route: &str, body: Value, expected: u16| {
            let app = app.clone();
            let req = axum::http::Request::post(format!("/projects/{pid}/director/{route}"))
                .header("host", "127.0.0.1:8797")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())).unwrap();
            async move {
                let response = app.oneshot(req).await.unwrap();
                let status = response.status();
                let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
                if status == 422 { return Value::Null; }
                serde_json::from_slice::<Value>(&bytes).unwrap()
            }
        };
        let ids: Vec<_> = book.blocks().map(|b| &b.id).collect();
        let review = post("review", json!({"ids":ids,"threshold_pct":10}), 200).await;
        let snapshot = review["snapshot"].as_str().unwrap();
        let voice = crate::engines::get(&book.settings.engine).unwrap().presets[1].id;
        let mut body = json!({"snapshot":snapshot,"audition":{
            "stage":"plan","scenes":request.audition.scenes,"cast":{"A":voice}
        }});
        let plan = post("candidates", body.clone(), 200).await;
        assert_eq!(plan["paid"], false);
        assert_eq!(plan["missing"], ids.len());
        assert_eq!(plan["scenes"][0]["items"][1]["voice"], voice);
        for (scene, expected) in plan["scenes"].as_array().unwrap().iter().zip(&request.audition.scenes) {
            assert_eq!(scene["chapter_id"], expected.chapter_id);
            for (item, id) in scene["items"].as_array().unwrap().iter().zip(&expected.block_ids) {
                assert_eq!(item["block_id"], id.as_str());
                assert_eq!(item["hit"], false);
                assert_eq!(item["reason"], "model_unavailable");
            }
        }
        let mut mixed = body.clone();
        mixed["block_id"] = json!(ids[0]);
        post("candidates", mixed, 422).await;
        let single = post("candidates", json!({"snapshot":snapshot,"block_id":ids[1]}), 400).await;
        assert_eq!(single["error"], "invalid_review");
        body["audition"]["stage"] = json!("render");
        body["audition"]["plan_id"] = plan["plan_id"].clone();
        let refused = post("candidates", body.clone(), 400).await;
        assert_eq!(refused["error"], "invalid_audition");
        body["audition"]["plan_id"] = json!("stale");
        assert_eq!(post("candidates", body.clone(), 409).await["error"], "plan_changed");
        body["snapshot"] = json!("stale");
        assert_eq!(post("candidates", body, 409).await["error"], "snapshot_changed");
        assert_eq!(fs::read(path).unwrap(), before);
        assert_eq!(fs::read(kept).unwrap(), audio);
        assert_eq!(fs::read_dir(takes).unwrap().count(), 1);
        assert!(!p.workspace.join(pid).join("tries").exists());
    }

    #[test]
    fn failed_second_render_and_cancellation_do_not_publish() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, book, request) = fixture(root.path());
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let path = crate::speech::project_path(&p.workspace, &pid);
        let before = fs::read(&path).unwrap();
        for cancel in [false, true] {
            let plan = plan(&p, &pid, book.clone(), 1, &request, &HashSet::new()).unwrap();
            let calls = Cell::new(0);
            let error = assemble(&p, &pid, plan, |_, _, _, _| {
                calls.set(calls.get() + 1);
                if calls.get() == 2 { return Err("failed".into()); }
                Ok(vec![0.2; 4800])
            }, || if cancel { Err("cancelled".into()) } else { Ok(()) }, || panic!()).unwrap_err();
            assert_eq!(calls.get(), if cancel { 0 } else { 2 });
            assert_eq!(error, if cancel { "cancelled" } else { "failed" });
            assert_eq!(fs::read_dir(p.workspace.join(&pid).join("tries")).unwrap().count(), 0);
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(fs::read(takes_dir(&p, &pid).join("kept.flac")).unwrap(), b"approved");
        }
    }

    #[test]
    fn reference_bytes_and_real_continuations_are_keyed() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut book, mut request) = fixture(root.path());
        book.settings.engine = "higgs".into();
        book.settings.voice = None;
        book.cast.clear();
        book.settings.continuation = true;
        let models = p.models_root.join("higgs-q8_0");
        fs::create_dir_all(&models).unwrap();
        fs::write(models.join("q8_0.gguf"), b"marker").unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
        let refs = p.workspace.join(&pid).join("refs");
        fs::create_dir_all(&refs).unwrap();
        fs::write(refs.join("own.wav"), b"first").unwrap();
        book.chapters[1].blocks[0].own_ref = Some(sp::OwnRef {
            file: "own.wav".into(), text: "Test".into(), whole: true,
        });
        let keys = |request: &Request| plan(&p, &pid, book.clone(), 1, request, &HashSet::new()).unwrap().files;
        let initial = keys(&request);
        assert_eq!(initial.len(), 4);
        let ids: Vec<_> = book.blocks().map(|b| b.id.clone()).collect();
        request.audition.preview_text.insert(ids[0].clone(), "Changed".into());
        let changed = keys(&request);
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(initial[id] != changed[id], i < 2);
        }
        fs::write(refs.join("own.wav"), b"other").unwrap();
        let replaced = keys(&request);
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(changed[id] != replaced[id], i == 2);
        }
    }

    #[test]
    fn reject_foreign_blocks_stale_plan_and_non_manual_forms() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid, mut book, mut request) = fixture(root.path());
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        request.snapshot = Inputs::read(&p, &pid).unwrap().snapshot;
        request.audition.stage = Stage::Render;
        request.audition.plan_id = Some("stale".into());
        assert_eq!(current(&p, &pid, &request).err(), Some("plan_changed"));
        request.audition.preview_text.insert("absent".into(), "Test".into());
        assert_eq!(selection(&mut book, &request.audition), Err("invalid_preview_text"));
        request.audition.preview_text.clear();
        request.audition.scenes[0].chapter_id = book.chapters[1].id.clone();
        assert_eq!(selection(&mut book, &request.audition), Err("wrong_chapter"));
        let body = json!({"snapshot":"s","audition":{"stage":"plan","scenes":[],"cast":{}}});
        assert_eq!(validate(&serde_json::from_value(body.clone()).unwrap(), true), Err("manual_only"));
        let mut mixed = body;
        mixed["block_id"] = json!("single");
        assert!(serde_json::from_value::<Request>(mixed).is_err());
        assert!(!p.workspace.join(pid).join("tries").exists());
    }
}
