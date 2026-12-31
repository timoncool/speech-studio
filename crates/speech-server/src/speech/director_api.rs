//! Маршруты режиссёра-LLM: сценарий подкаста — новый проект Speech с репликами спикеров; разметка главы по
//! персонажам — назначение ролей с нарезкой только чистого текста. Обе задачи идут общей очередью: модель
//! (своя Gemma, сервер пользователя или OpenRouter — как выбрано в настройках) занимает видеокарту, поэтому озвучка
//! перед ней выгружается.

use axum::extract::{Path as AxPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::speech::{director, project as sp};
use crate::speech::director::Speaker;
use crate::app::refuse;
use crate::speech::project::Block;
use crate::{jobs, AppState};

struct LlmPaths {
    repo_root: std::path::PathBuf,
    llama_bin: std::path::PathBuf,
    models_root: std::path::PathBuf,
    workspace: std::path::PathBuf,
}

fn llm(p: &LlmPaths, progress: &dyn Fn(Value)) -> Result<crate::app::llm::LlmProvider, String> {
    crate::app::ensure_llm_components(&p.repo_root, &p.models_root, &|ev| progress(ev))?;
    if crate::engines::models::llm_backend(&p.models_root, "llm") == crate::engines::models::LlmBackend::Local
        && !crate::engines::tts_host::keep_loaded(&p.models_root)
    {
        crate::engines::tts_host::unload();
    }
    let (mt_model, mmproj) = crate::engines::models::resolve_mt(&p.models_root, &crate::engines::models::load_selection(&p.models_root));
    let open = crate::app::llm::LlmOpen { llama_bin: &p.llama_bin, mt_model: &mt_model, mmproj: &mmproj, repo_root: &p.repo_root, models_root: &p.models_root };
    crate::app::llm::open(&open, crate::app::llm::LlmMode::Text)
}

fn paths(st: &AppState) -> LlmPaths {
    LlmPaths { repo_root: st.repo_root.clone(), llama_bin: st.llama_bin.clone(), models_root: st.models_root.clone(), workspace: st.workspace.clone() }
}

fn step(progress: &dyn Fn(Value), msg: String, pct: i64) {
    progress(json!({ "type": "progress", "stage": "director", "msg": msg, "pct": pct }));
}

#[derive(Deserialize)]
pub struct PodcastReq {
    #[serde(default)]
    name: String,
    topic: String,
    speakers: Vec<Speaker>,
    #[serde(default = "auto")]
    lang: String,
    #[serde(default = "five")]
    minutes: u32,
}

fn auto() -> String {
    "auto".into()
}

fn five() -> u32 {
    5
}

/// POST /projects/podcast {topic, speakers:[{name, manner}], lang?, minutes?, name?} — сценарий подкаста задачей; итог —
/// {project_id}.
pub async fn podcast(State(st): State<AppState>, Json(req): Json<PodcastReq>) -> Response {
    if req.topic.trim().is_empty() || req.speakers.len() < 2 || req.speakers.iter().any(|s| s.name.trim().is_empty()) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", t!("director-need-topic"));
    }
    let p = paths(&st);
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        step(&cb, t!("director-starting"), 2);
        let provider = llm(&p, &cb)?;
        step(&cb, t!("director-writing", model = provider.describe()), 20);
        let lines = director::write_podcast(provider.client(), req.topic.trim(), &req.speakers, &req.lang, req.minutes)?;
        let name = if req.name.trim().is_empty() { req.topic.trim().chars().take(60).collect() } else { req.name.trim().to_string() };
        let mut project = sp::SpeechProject { name, created: sp::now(), ..Default::default() };
        project.settings.lang = req.lang.clone();
        let blocks = lines.into_iter().map(|l| Block { id: sp::new_id(), speaker: l.speaker, text: l.text.trim().to_string(), direction: l.direction.trim().to_string(), ..Default::default() }).collect();
        project.chapters.push(sp::Chapter { id: sp::new_id(), title: String::new(), blocks });
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &project)?;
        step(&cb, t!("director-done"), 100);
        Ok(json!({ "project_id": pid }))
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Write, None), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

#[derive(Deserialize)]
pub struct CastReq {
    chapter: String,
}

fn cast_text(chapter: &sp::Chapter) -> String {
    chapter.blocks.iter().filter(|b| !b.hidden).map(|b| b.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn cast_blocks(chapter: &sp::Chapter, lines: &[director::Line], narrator: &str) -> Result<Vec<Block>, String> {
    let mismatch = || t!("director-cue-mismatch");
    if lines.iter().any(|line| line.text.trim().is_empty() || line.speaker.trim().is_empty()) {
        return Err(mismatch());
    }
    let neutral = |b: &Block| b.speaker.trim().is_empty() || b.speaker.trim() == narrator;
    // Любое дополнительное поле, в том числе одна граница Some(0.0), привязывает разметку к исходным блокам.
    let plain = chapter.blocks.iter().all(|b| {
        neutral(b) && !b.text.trim().is_empty()
            && *b == Block { id: b.id.clone(), speaker: b.speaker.clone(), text: b.text.clone(), ..Default::default() }
    });
    let mut words = lines.iter().flat_map(|line| {
        line.text.split_whitespace().enumerate().map(move |(i, word)| (line, i, word))
    });
    let mut blocks = Vec::with_capacity(if plain { lines.len() } else { chapter.blocks.len() });
    for block in &chapter.blocks {
        if block.hidden || block.text.trim().is_empty() {
            blocks.push(block.clone());
            continue;
        }
        let mut speaker = "";
        let mut direction = "";
        for word in block.text.split_whitespace() {
            let mut rest = word;
            while !rest.is_empty() {
                let (line, index, part) = words.next().ok_or_else(mismatch)?;
                // Граница реплик возможна и без пробела (например, в китайском), но пробел внутри строки значим.
                if rest.len() != word.len() && index != 0 {
                    return Err(mismatch());
                }
                rest = rest.strip_prefix(part).ok_or_else(mismatch)?;
                if plain {
                    continue;
                }
                let who = line.speaker.trim();
                let how = line.direction.trim();
                if (!speaker.is_empty() && speaker != who) || (!direction.is_empty() && !how.is_empty() && direction != how) {
                    return Err(mismatch());
                }
                speaker = who;
                if !how.is_empty() {
                    direction = how;
                }
            }
        }
        if !plain {
            let mut marked = block.clone();
            if neutral(block) {
                marked.speaker = speaker.to_string();
            }
            if block.direction.trim().is_empty() && !direction.is_empty() {
                marked.direction = direction.to_string();
            }
            blocks.push(marked);
        }
    }
    if words.next().is_some() {
        return Err(mismatch());
    }
    if plain {
        blocks.extend(lines.iter().map(|line| Block {
            id: sp::new_id(),
            speaker: line.speaker.trim().to_string(),
            text: line.text.trim().to_string(),
            direction: line.direction.trim().to_string(),
            ..Default::default()
        }));
    }
    Ok(blocks)
}

fn commit_cast(
    workspace: &std::path::Path,
    pid: &str,
    snapshot: &sp::Chapter,
    narrator: &str,
    lines: &[director::Line],
    people: Vec<director::Person>,
) -> Result<usize, String> {
    jobs::check_cancelled()?;
    let blocks = cast_blocks(snapshot, lines, narrator)?;
    let accepted = blocks.iter().filter(|b| !b.hidden && !b.text.trim().is_empty());
    let made = accepted.clone().count();
    let speakers: std::collections::HashSet<_> = accepted.map(|b| b.speaker.as_str()).collect();
    let people: Vec<_> = people.into_iter().filter(|p| {
        speakers.contains(p.name.as_str()) && (!p.gender.is_empty() || !p.age.is_empty())
    }).collect();
    let save = || super::storage::try_edit(workspace, pid, |fresh| {
        let chapter = fresh.chapters.iter_mut().find(|c| c.id == snapshot.id)
            .filter(|c| **c == *snapshot).ok_or_else(|| t!("director-cue-changed"))?;
        chapter.blocks = blocks;
        for p in people {
            let c = fresh.characters.entry(p.name).or_default();
            if c.gender.is_empty() {
                c.gender = p.gender;
            }
            if c.age.is_empty() {
                c.age = p.age;
            }
        }
        Ok(made)
    });
    let Some(job) = jobs::current() else { return save() };
    let mut result = None;
    job.commit_preview(|| result = Some(save()))?;
    result.expect("commit_preview ran the publication")
}

/// POST /projects/{pid}/cast {chapter} — разметить главу на рассказчика и персонажей задачей.
pub async fn cast(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(req): Json<CastReq>) -> Response {
    let project = match crate::speech::load(&st.workspace, &pid) {
        Ok(p) => p,
        Err(e) => return refuse(StatusCode::NOT_FOUND, "no_project", e),
    };
    if !project.chapters.iter().any(|c| c.id == req.chapter) {
        return refuse(StatusCode::NOT_FOUND, "no_chapter", req.chapter);
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        jobs::check_cancelled()?;
        let project = crate::speech::load(&p.workspace, &pid2)?;
        let chapter = project.chapters.iter().find(|c| c.id == req.chapter).ok_or_else(|| req.chapter.clone())?;
        let text = cast_text(chapter);
        let narrator = t!("speech-narrator");
        let mut known: Vec<director::Person> = Vec::new();
        for (name, c) in &project.characters {
            director::register(&mut known, director::Person { name: name.clone(), gender: c.gender.clone(), age: c.age.clone() }, &narrator);
        }
        let lines_speaker = t!("speech-lines");
        for b in project.blocks().filter(|b| b.speaker != lines_speaker) {
            director::register(&mut known, director::Person { name: b.speaker.clone(), ..Default::default() }, &narrator);
        }
        jobs::check_cancelled()?;
        step(&cb, t!("director-starting"), 2);
        let provider = llm(&p, &cb)?;
        jobs::check_cancelled()?;
        let (lines, people) = director::cast_audiobook(provider.client(), &text, &narrator, &known, &project.settings.lang, &|n, of| {
            step(&cb, t!("director-casting", n = n as i64, total = of as i64), (5 + n * 90 / of.max(1)) as i64);
        })?;
        let made = commit_cast(&p.workspace, &pid2, chapter, &narrator, &lines, people)?;
        step(&cb, t!("director-done"), 100);
        Ok(json!({ "blocks": made }))
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Cast, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

#[derive(Deserialize)]
pub struct EnrichReq {
    #[serde(default)]
    ids: Option<Vec<String>>,
    /// `tags` (default) — expression tags by meaning; `punctuation` — punctuation for reading aloud; `rewrite` — the
    /// lines worded anew as `instruction` says.
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    instruction: Option<String>,
}

#[derive(Deserialize)]
pub struct ExtendReq {
    #[serde(default = "five")]
    minutes: u32,
    /// Where the script goes next, when the person has a wish.
    #[serde(default)]
    direction: String,
}

/// POST /projects/{pid}/extend {minutes?, direction?} — the director writes what comes next in the project's script, for
/// the speakers it has, as a job; the project is not changed: the result is the new lines, which the window or the
/// agent adds after the last block.
pub async fn extend(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(req): Json<ExtendReq>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        let project = crate::speech::load(&p.workspace, &pid2)?;
        let written: Vec<(String, String)> = project.blocks().filter(|b| !b.hidden && !crate::speech::project::says_nothing(&b.text)).map(|b| (b.speaker.clone(), b.text.clone())).collect();
        let mut speakers: Vec<director::Speaker> = Vec::new();
        for (name, _) in &written {
            if !speakers.iter().any(|s| &s.name == name) {
                speakers.push(director::Speaker { name: name.clone(), manner: String::new() });
            }
        }
        if written.is_empty() {
            return Err(t!("director-nothing-written"));
        }
        step(&cb, t!("director-starting"), 2);
        let provider = llm(&p, &cb)?;
        step(&cb, t!("director-writing", model = provider.describe()), 20);
        let lines = director::continue_script(provider.client(), &speakers, &written, &project.settings.lang, req.minutes, &req.direction)?;
        step(&cb, t!("director-done"), 100);
        Ok(json!({ "lines": lines.into_iter().map(|l| json!({ "speaker": l.speaker, "text": l.text.trim(), "direction": l.direction.trim() })).collect::<Vec<_>>() }))
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Write, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// POST /projects/{pid}/enrich {ids?} — режиссёр предлагает теги экспрессии по смыслу (только теги движка блока,
/// слова не меняются) задачей; проект не меняется, ответ — что было и что станет: применяет окно или агент.
pub async fn enrich(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(req): Json<EnrichReq>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        let project = crate::speech::load(&p.workspace, &pid2)?;
        let wanted = |b: &&Block| !b.hidden && !crate::speech::project::says_nothing(&b.text) && req.ids.as_ref().is_none_or(|ids| ids.contains(&b.id));
        if req.mode.as_deref() == Some("punctuation") {
            let blocks: Vec<(String, String, String)> = project.blocks().filter(wanted).map(|b| (b.id.clone(), b.speaker.clone(), b.text.clone())).collect();
            step(&cb, t!("director-starting"), 2);
            let provider = llm(&p, &cb)?;
            let (made, refused) = director::punctuate(provider.client(), &blocks, &project.settings.lang, &|n, of| {
                step(&cb, t!("director-punctuating", n = (n + 1) as i64, total = of as i64), (5 + n * 90 / of.max(1)) as i64);
            })?;
            step(&cb, t!("director-done"), 100);
            return Ok(json!({ "changes": made.into_iter().map(|c| json!({ "id": c.id, "before": c.before, "after": c.after })).collect::<Vec<_>>(), "refused": refused }));
        }
        if req.mode.as_deref() == Some("rewrite") {
            let instruction = req.instruction.as_deref().map(str::trim).filter(|i| !i.is_empty()).ok_or_else(|| t!("director-no-instruction"))?;
            let blocks: Vec<(String, String, String)> = project.blocks().filter(wanted).map(|b| (b.id.clone(), b.speaker.clone(), b.text.clone())).collect();
            step(&cb, t!("director-starting"), 2);
            let provider = llm(&p, &cb)?;
            let (made, refused) = director::rewrite_as_asked(provider.client(), &blocks, &project.settings.lang, instruction, &|n, of| {
                step(&cb, t!("director-rewriting", n = (n + 1) as i64, total = of as i64), (5 + n * 90 / of.max(1)) as i64);
            })?;
            step(&cb, t!("director-done"), 100);
            return Ok(json!({ "changes": made.into_iter().map(|c| json!({ "id": c.id, "before": c.before, "after": c.after })).collect::<Vec<_>>(), "refused": refused }));
        }
        if let Some(m) = req.mode.as_deref().filter(|m| *m != "tags") {
            return Err(format!("mode {m} is not tags, punctuation or rewrite"));
        }
        let mut groups: Vec<(crate::engines::Engine, Vec<(String, String, String)>)> = Vec::new();
        for b in project.blocks().filter(wanted) {
            let Some(engine) = crate::engines::get(project.engine_of(b)).filter(|e| !e.tags.is_empty()) else { continue };
            match groups.iter_mut().find(|(e, _)| e.id == engine.id) {
                Some((_, list)) => list.push((b.id.clone(), b.speaker.clone(), b.text.clone())),
                None => groups.push((engine, vec![(b.id.clone(), b.speaker.clone(), b.text.clone())])),
            }
        }
        if groups.is_empty() {
            let name = crate::engines::get(&project.settings.engine).map_or(project.settings.engine.clone(), |e| e.name.to_string());
            return Err(t!("director-no-tags", engine = name));
        }
        step(&cb, t!("director-starting"), 2);
        let provider = llm(&p, &cb)?;
        let (mut changes, mut refused) = (Vec::new(), 0);
        for (engine, blocks) in &groups {
            let (made, no) = director::enrich(provider.client(), engine, blocks, &project.settings.lang, &|n, of| {
                step(&cb, t!("director-enriching", n = (n + 1) as i64, total = of as i64), (5 + n * 90 / of.max(1)) as i64);
            })?;
            changes.extend(made.into_iter().map(|c| json!({ "id": c.id, "before": c.before, "after": c.after })));
            refused += no;
        }
        step(&cb, t!("director-done"), 100);
        Ok(json!({ "changes": changes, "refused": refused }))
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Enrich, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::{load, project_path, save};
    use crate::text::subimport::parse;
    use std::path::Path;

    fn line(speaker: &str, text: &str, direction: &str) -> director::Line {
        director::Line { speaker: speaker.into(), text: text.into(), direction: direction.into() }
    }

    fn saved(mut project: sp::SpeechProject) -> (tempfile::TempDir, String, sp::SpeechProject) {
        let root = tempfile::tempdir().unwrap();
        let pid = sp::new_id();
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: sp::new_id(), find: "замок".into(), say: "з+амок".into(), ..Default::default()
        });
        save(root.path(), &pid, &project).unwrap();
        let snapshot = load(root.path(), &pid).unwrap();
        assert_eq!(snapshot, project);
        (root, pid, snapshot)
    }

    #[test]
    fn ass_cast_keeps_names_audio_and_edits_across_repeated_commits() {
        let narrator = t!("speech-narrator");
        let cues = parse(concat!(
            "[Events]\nFormat: Start, End, Style, Actor, Name, Text\n",
            "Dialogue: 0:00:00.00,0:00:02.25,Red,Иван,Анна,[Борис] Привет, друг!\n",
            "Dialogue: 0:00:01.50,0:00:03.00,Green,Борис, ,Да.\n",
            "Dialogue: 0:00:04.00,0:00:05.00,Blue,,Анна,Скрыто.\n",
            "Dialogue: 0:00:06.00,0:00:08.00,Red,,,Без имени.\n",
            "Dialogue: 0:00:09.00,0:00:10.00,Blue,,,Да."
        ), "ass");
        let mut project = sp::from_cues("ASS", &cues, &narrator);
        assert!(project.settings.timeline);
        let blocks = &mut project.chapters[0].blocks;
        assert_eq!(blocks[0].speaker, "Анна");
        assert_eq!(blocks[0].text, "[Борис] Привет, друг!");
        assert_eq!(blocks[1].speaker, "Борис");
        assert_eq!(blocks[3].speaker, narrator);
        assert_eq!(blocks[4].speaker, narrator);
        blocks[2].hidden = true;
        let edited = &mut blocks[3];
        edited.text = "  Без\n\u{a0}имени.  ".into();
        edited.note = "Проверено".into();
        edited.direction = "  шёпотом  ".into();
        edited.review = "approved".into();
        edited.approved_take = Some(7);
        edited.voice = Some("Voice".into());
        edited.own_ref = Some(sp::OwnRef { file: "ref.wav".into(), text: "Да.".into(), whole: true });
        edited.takes.push(sp::Take { n: 7, file: "take.wav".into(), duration: 1.5, text: "Без имени.".into(), ..Default::default() });
        edited.active = Some(7);
        edited.pinned = Some(7);
        blocks.push(Block { id: sp::new_id(), text: " \t".into(), ..Default::default() });
        project.cast.insert("Анна".into(), "Voice".into());
        project.characters.insert("Анна".into(), sp::Character { gender: "female".into(), age: "adult".into() });
        let (root, pid, snapshot) = saved(project);
        let ws = root.path();
        let chapter = &snapshot.chapters[0];
        assert_eq!(cast_text(chapter), "[Борис] Привет, друг!\n\nДа.\n\nБез\n\u{a0}имени.\n\nДа.");
        let lines = [
            line("Иван", "[Борис] Привет, друг! Да.", ""),
            line("Оля", "Без имени.", "громко"),
            line("Пётр", "Да.", "тихо"),
        ];
        let people = vec![
            director::Person { name: "Иван".into(), gender: "male".into(), age: "adult".into() },
            director::Person { name: "Анна".into(), gender: "male".into(), age: "child".into() },
            director::Person { name: "Оля".into(), gender: "female".into(), age: "teen".into() },
        ];
        let revision = crate::app::project_revision_at(&ws.join(&pid)).unwrap();
        assert_eq!(commit_cast(ws, &pid, chapter, &narrator, &lines, people).unwrap(), 4);
        assert_eq!(crate::app::project_revision_at(&ws.join(&pid)).unwrap(), revision + 1);
        let mut expected = snapshot.clone();
        expected.chapters[0].blocks[3].speaker = "Оля".into();
        expected.chapters[0].blocks[4].speaker = "Пётр".into();
        expected.chapters[0].blocks[4].direction = "тихо".into();
        expected.characters.insert("Оля".into(), sp::Character { gender: "female".into(), age: "teen".into() });
        let reopened = load(ws, &pid).unwrap();
        assert_eq!(reopened, expected);
        let again = [line("Иван", &cast_text(&reopened.chapters[0]), "")];
        assert_eq!(commit_cast(ws, &pid, &reopened.chapters[0], &narrator, &again, vec![]).unwrap(), 4);
        assert_eq!(load(ws, &pid).unwrap(), expected);
    }

    #[test]
    fn signed_srt_keeps_equal_starts_overlaps_and_repeated_words_without_timeline() {
        let narrator = t!("speech-narrator");
        let cues = parse(concat!(
            "00:00:00,000 --> 00:00:02,125\nАнна: Да.\n\n",
            "00:00:00,000 --> 00:00:01,000\nБорис: Да.\n\n",
            "00:00:01,000 --> 00:00:03,750\nАнна: Да.\n\n",
            "00:00:05,000 --> 00:00:07,000\nБез имени.\n\n",
            "00:00:08,000 --> 00:00:09,000\nБез имени."
        ), "srt");
        let mut project = sp::from_cues("SRT", &cues, &narrator);
        project.settings.timeline = false;
        let (root, pid, snapshot) = saved(project);
        let chapter = &snapshot.chapters[0];
        let turns: Vec<_> = chapter.blocks.iter().map(|b| (b.speaker.as_str(), b.text.as_str(), b.start, b.end)).collect();
        assert_eq!(turns, [
            ("Анна", "Да.", Some(0.0), Some(2.125)),
            ("Борис", "Да.", Some(0.0), Some(1.0)),
            ("Анна", "Да.", Some(1.0), Some(3.75)),
            (&narrator, "Без имени.", Some(5.0), Some(7.0)),
            (&narrator, "Без имени.", Some(8.0), Some(9.0)),
        ]);
        assert_ne!(chapter.blocks[0].id, chapter.blocks[1].id);
        let lines = [
            line("Нина", "Да. Да. Да.", ""),
            line("Пётр", "Без", ""),
            line("Пётр", "имени.", "тихо"),
            line("Нина", "Без имени.", ""),
        ];
        assert_eq!(commit_cast(root.path(), &pid, chapter, &narrator, &lines, vec![]).unwrap(), 5);
        let mut expected = snapshot;
        expected.chapters[0].blocks[3].speaker = "Пётр".into();
        expected.chapters[0].blocks[3].direction = "тихо".into();
        expected.chapters[0].blocks[4].speaker = "Нина".into();
        assert_eq!(load(root.path(), &pid).unwrap(), expected);
    }

    #[test]
    fn mixed_numbered_srt_many_roles_preserves_cues_takes_and_manual_edits() {
        let narrator = t!("speech-narrator");
        let names = ["Анна", "Борис", "Вера", "Глеб", "Дарья", "Елена", "Жанна", "Зоя", "Иван", "Кира"];
        let mut srt = String::new();
        for i in 0..13 {
            let text = if i < names.len() { format!("{}: Да.", names[i]) }
                else if i == 12 { "Повтор снова.".to_string() }
                else { "Да.".to_string() };
            srt.push_str(&format!("{}\r\n00:00:{:02},000 --> 00:00:{:02},500\r\n{}\r\n\r\n", i + 1, i, i, text));
        }
        let cues = parse(&srt, "srt");
        assert_eq!(cues.len(), 13);
        let mut project = sp::from_cues("Mixed SRT", &cues, &narrator);
        assert!(project.settings.timeline);
        let blocks = &mut project.chapters[0].blocks;
        assert_eq!(blocks.len(), 13);
        for (i, block) in blocks.iter().enumerate() {
            assert_eq!(block.speaker, if i < names.len() { names[i] } else { &narrator });
            assert_eq!(block.text, if i == 12 { "Повтор снова." } else { "Да." });
            assert_eq!((block.start, block.end), (Some(i as f64), Some(i as f64 + 0.5)));
        }
        assert_eq!(blocks.iter().map(|b| &b.id).collect::<std::collections::HashSet<_>>().len(), 13);
        blocks[0].takes = vec![
            sp::Take { n: 1, file: "first.wav".into(), text: "Да.".into(), ..Default::default() },
            sp::Take { n: 2, file: "second.wav".into(), text: "Да.".into(), ..Default::default() },
        ];
        blocks[0].active = Some(2);
        blocks[0].pinned = Some(1);
        blocks[10].takes.push(sp::Take { n: 3, file: "neutral.wav".into(), text: "Да.".into(), ..Default::default() });
        let (root, pid, original) = saved(project);
        let ws = root.path();
        let lines: Vec<_> = original.chapters[0].blocks.iter().enumerate().map(|(i, b)| {
            let who = if i < names.len() { "Модель" } else if i == 11 { "Пётр" } else { "Оля" };
            line(who, &b.text, if i == 12 { "тихо" } else { "" })
        }).collect();

        // A changed word must refuse the entire cast, including metadata, on disk.
        let mut bad = lines.clone();
        bad[12].text = "Другое слово.".into();
        assert_refused(ws, &pid, &original.chapters[0], &bad, t!("director-cue-mismatch"));

        // A manual role change after the model took its snapshot must not be overwritten.
        let mut manual = original.clone();
        manual.chapters[0].blocks[2].speaker = "Ручная роль".into();
        save(ws, &pid, &manual).unwrap();
        assert_refused(ws, &pid, &original.chapters[0], &lines, t!("director-cue-changed"));
        let snapshot = load(ws, &pid).unwrap();
        assert_eq!(snapshot, manual);
        let people = vec![
            director::Person { name: "Модель".into(), gender: "male".into(), age: "adult".into() },
            director::Person { name: "Оля".into(), gender: "female".into(), age: "adult".into() },
        ];
        assert_eq!(commit_cast(ws, &pid, &snapshot.chapters[0], &narrator, &lines, people).unwrap(), 13);
        let mut expected = snapshot.clone();
        expected.chapters[0].blocks[10].speaker = "Оля".into();
        expected.chapters[0].blocks[11].speaker = "Пётр".into();
        expected.chapters[0].blocks[12].speaker = "Оля".into();
        expected.chapters[0].blocks[12].direction = "тихо".into();
        expected.characters.insert("Оля".into(), sp::Character { gender: "female".into(), age: "adult".into() });
        let reopened = load(ws, &pid).unwrap();
        assert_eq!(reopened, expected);
        assert_eq!(reopened.chapters[0].blocks[0].start, Some(0.0));
        assert_eq!(reopened.chapters[0].blocks[2].speaker, "Ручная роль");
        assert!(!reopened.characters.contains_key("Модель"));
        assert_eq!(reopened.chapters[0].blocks[0].takes.len(), 2);
        assert_eq!(reopened.chapters[0].blocks[10].takes.len(), 1);
    }

    fn assert_refused(ws: &Path, pid: &str, chapter: &sp::Chapter, lines: &[director::Line], error: String) {
        let state = || (
            std::fs::read(project_path(ws, pid)).unwrap(),
            std::fs::read(ws.join(pid).join("dictionary.json")).unwrap(),
            crate::app::project_revision_at(&ws.join(pid)).unwrap(),
        );
        let saved = load(ws, pid).unwrap();
        let people = vec![director::Person { name: "Оля".into(), gender: "female".into(), age: "adult".into() }];
        let before = state();
        let result = commit_cast(ws, pid, chapter, &t!("speech-narrator"), lines, people);
        assert_eq!(result.unwrap_err(), error);
        assert_eq!(state(), before);
        assert_eq!(load(ws, pid).unwrap(), saved);
    }

    #[test]
    fn timed_unlabelled_cues_reject_ambiguous_or_incomplete_casts_without_writing() {
        let narrator = t!("speech-narrator");
        let cues = parse("00:00.000 --> 00:01.500\nРаз два.\n\n00:02.000 --> 00:03.000\nТри.", "vtt");
        let mut project = sp::from_cues("VTT", &cues, &narrator);
        project.settings.timeline = false;
        let (root, pid, snapshot) = saved(project);
        let chapter = &snapshot.chapters[0];
        for lines in [
            vec![line("Оля", "Раз", ""), line("Иван", "два. Три.", "")],
            vec![line("Оля", "Раз", "тихо"), line("Оля", "два. Три.", "громко")],
            vec![line("Оля", "Раз два.", "")],
            vec![line("Оля", "Раз три. Три.", "")],
            vec![line("Оля", "Три. Раз два.", "")],
            vec![line("Оля", "Раз два. Три. Ещё.", "")],
            vec![line("Оля", "Раздва. Три.", "")],
        ] {
            assert_refused(root.path(), &pid, chapter, &lines, t!("director-cue-mismatch"));
        }
        let lines = [line("Оля", "Раз  два.\nТри.", "")];
        assert_eq!(commit_cast(root.path(), &pid, chapter, &narrator, &lines, vec![]).unwrap(), 2);
        let mut expected = snapshot;
        for b in &mut expected.chapters[0].blocks {
            b.speaker = "Оля".into();
        }
        assert_eq!(load(root.path(), &pid).unwrap(), expected);
    }

    #[test]
    fn only_a_change_to_the_cast_chapter_invalidates_the_snapshot() {
        let narrator = t!("speech-narrator");
        let cues = parse("00:00.000 --> 00:01.000\nРаз.\n\n00:02.000 --> 00:03.000\nДва.", "srt");
        let mut project = sp::from_cues("P", &cues, &narrator);
        project.chapters.extend(sp::from_text("P", "Соседняя глава.", &narrator).chapters);
        let (root, pid, snapshot) = saved(project);
        let ws = root.path();
        let chapter = &snapshot.chapters[0];
        let lines = [line("Оля", "Раз. Два.", "")];
        for change in 0..6 {
            let mut fresh = snapshot.clone();
            let blocks = &mut fresh.chapters[0].blocks;
            match change {
                0 => blocks.swap(0, 1),
                1 => blocks[0].speaker = "Иван".into(),
                2 => blocks[0].takes.push(sp::Take { n: 1, file: "one.wav".into(), ..Default::default() }),
                3 => blocks[0].end = Some(1.5),
                4 => blocks[1].text = "Изменение.".into(),
                _ => { fresh.chapters.remove(0); }
            }
            save(ws, &pid, &fresh).unwrap();
            assert_refused(ws, &pid, chapter, &lines, t!("director-cue-changed"));
        }
        let mut fresh = snapshot.clone();
        fresh.chapters[1].blocks[0].text = "Правка соседней главы.".into();
        save(ws, &pid, &fresh).unwrap();
        assert_eq!(commit_cast(ws, &pid, chapter, &narrator, &lines, vec![]).unwrap(), 2);
        for block in &mut fresh.chapters[0].blocks {
            block.speaker = "Оля".into();
        }
        assert_eq!(load(ws, &pid).unwrap(), fresh);
    }

    #[tokio::test]
    async fn cancellation_after_casting_refuses_publication() {
        let narrator = t!("speech-narrator");
        let (root, pid, snapshot) = saved(sp::from_text("P", "Hello.", &narrator));
        let ws = root.path().to_owned();
        let revision = crate::app::project_revision_at(&ws.join(&pid)).unwrap();
        let queue = jobs::JobQueue::new();
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let chapter = snapshot.chapters[0].clone();
        let project = pid.clone();
        let meta = jobs::JobMeta::new(jobs::JobKind::Cast, Some(&pid));
        let id = queue.enqueue(meta, Box::new(move |_| {
            let lines = [line("Alice", "Hello.", "calm")];
            ready.send(()).unwrap();
            wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            let made = commit_cast(&ws, &project, &chapter, &narrator, &lines, vec![])?;
            Ok(json!({"blocks":made}))
        })).await.unwrap();
        started.await.unwrap();
        queue.cancel(&id).await.unwrap();
        release.send(()).unwrap();
        assert_eq!(queue.wait(&id, 3).await.unwrap()["status"], "cancelled");
        assert_eq!(crate::app::project_revision_at(&root.path().join(&pid)).unwrap(), revision);
        assert_eq!(load(root.path(), &pid).unwrap(), snapshot);
    }

    #[test]
    fn plain_prose_can_still_split_into_several_lines() {
        let narrator = t!("speech-narrator");
        let (root, pid, snapshot) = saved(sp::from_text("P", "— Стой! — сказала Оля.", &narrator));
        let chapter = &snapshot.chapters[0];
        assert_eq!(chapter.blocks.len(), 1);
        let lines = [line("Оля", "— Стой!", "громко"), line(&narrator, "— сказала Оля.", "")];
        assert_eq!(commit_cast(root.path(), &pid, chapter, &narrator, &lines, vec![]).unwrap(), 2);
        let reopened = load(root.path(), &pid).unwrap();
        let parts: Vec<_> = reopened.blocks().map(|b| (b.speaker.as_str(), b.text.as_str(), b.direction.as_str())).collect();
        assert_eq!(parts, [("Оля", "— Стой!", "громко"), (&narrator, "— сказала Оля.", "")]);
    }

    #[test]
    fn signed_untimed_dialogue_keeps_its_actors() {
        let narrator = t!("speech-narrator");
        let (root, pid, snapshot) = saved(sp::from_text("P", "Анна: Да.\nБорис: Нет.", &narrator));
        let chapter = &snapshot.chapters[0];
        assert_eq!(chapter.blocks[0].speaker, "Анна");
        assert_eq!(chapter.blocks[1].speaker, "Борис");
        let lines = [line(&narrator, "Да. Нет.", "")];
        assert_eq!(commit_cast(root.path(), &pid, chapter, &narrator, &lines, vec![]).unwrap(), 2);
        assert_eq!(load(root.path(), &pid).unwrap(), snapshot);
    }
}
