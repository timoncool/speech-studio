//! Задачи Listening. Распознавание — конвейер анализа Dub: запись в 16 кГц моно, при желании голос отдельно от музыки
//! (Roformer), диаризация (Sortformer; при заданном числе спикеров — с WeSpeaker), распознаватель (Parakeet, Whisper
//! или OpenRouter), реплика режется на слове смены спикера, галлюцинации помечаются и скрываются по голосу на
//! интервале, обрывки одной фразы склеиваются, словарь исправлений правит слова. Монтаж по тексту собирает новую
//! запись без вырезанного и новый проект с теми же строками.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dub_asr::{hallucination_kind, HallucinationRules};
use serde_json::{json, Value};

use crate::engines::acpp;
use crate::engines::separation_target::Separation;
use crate::engines::asr::{planned_engine, ServerPlan};
use crate::listening::project as lp;
use crate::listening::project::{Fix, Line, ListenProject, Made, Word};
use crate::app::Localize;
use super::model_routes::{self, Timing};

pub(super) mod cue_boundaries;
pub(super) mod dialogue_copy;
pub(super) mod range_asr;
mod wav_windows;
use wav_windows::active_spans;
use crate::audio::wavio::MonoReader;

#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod separation_device_tests;
pub(super) mod region;

#[derive(Clone)]
pub struct ListenPaths {
    pub repo_root: PathBuf,
    pub workspace: PathBuf,
    pub models_root: PathBuf,
    pub sortformer_onnx: PathBuf,
}

/// Доля интервала реплики со звуком, начиная с которой похожая на галлюцинацию реплика считается сказанной.
const VOICE_MIN_COVER: f64 = 0.3;

enum Engine {
    Profile(crate::engines::profiles::ProfileSelection),
    Local(crate::engines::models::AsrChoice, &'static str, Option<ServerPlan>),
    Cloud(String),
    Fal(String),
}

fn check_profile_devices(settings: &lp::Settings, full: bool) -> Result<(), String> {
    let Some(profiles) = &settings.profiles else { return Ok(()) };
    let diar = if full { profiles.diar.as_ref() } else { None };
    for profile in [profiles.asr.as_ref(), profiles.align.as_ref(), diar].into_iter().flatten() {
        let snapshot = crate::jobs::current_components().ok_or("missing job snapshot")?;
        if let Some(assignment) = snapshot.audio_assignment(&profile.route_id).map_err(|e| e.to_string())? {
            if profile.target_id.as_deref() != Some(assignment.request.requested_target_id.as_str()) {
                return Err("device_changed".into());
            }
            let lease = snapshot.acquire(&assignment.request.unit).map_err(|e| e.to_string())?;
            if lease.generation() != assignment.generation {
                return Err("generation_changed".into());
            }
        }
    }
    Ok(())
}

/// The recogniser a recording in `lang` gets: the project's, else the studio's, and Whisper for a language the studio's
/// audio.cpp ASR model does not know (then `true`).
fn picked_engine(sel: &Value, project: &ListenProject, lang: &str) -> (String, bool) {
    if crate::app::recognition::tinyasr_requested(sel, &project.settings.engine) {
        return ("tinyasr".into(), false);
    }
    let studio = sel.get("asr_engine").and_then(Value::as_str).unwrap_or("parakeet").to_string();
    match project.settings.engine.as_str() {
        "" => match crate::engines::recognition::chosen(&studio, sel.get("asr").and_then(Value::as_str)) {
            Some(m) if !crate::engines::recognition::knows(m, lang) => ("whisper".to_string(), true),
            _ => (studio, false),
        },
        e => (e.to_string(), false),
    }
}

/// `engine_for` after the local recogniser it picks is downloaded, if it was not.
fn ready_engine(p: &ListenPaths, project: &ListenProject, lang: &str, progress: &dyn Fn(Value)) -> Result<Engine, String> {
    if let Some(profile) = project.settings.profiles.as_ref().and_then(|s| s.asr.as_ref()) {
        if model_routes::slotted(profile, "asr")? {
            return Ok(Engine::Profile(profile.clone()));
        }
        let (choice, tag) = model_routes::asr(p, profile, lang)?;
        let plan = ServerPlan::for_choice(&choice)?.ok_or("missing_contract")?;
        plan.check_profile(profile)?;
        return Ok(Engine::Local(choice, tag, Some(plan)));
    }
    engine_for(p, project, lang, Some(progress))
}

fn engine_for(p: &ListenPaths, project: &ListenProject, lang: &str, progress: Option<&dyn Fn(Value)>) -> Result<Engine, String> {
    let mut sel = crate::engines::models::load_selection(&p.models_root);
    let (picked, for_lang) = picked_engine(&sel, project, lang);
    if picked == "tinyasr" {
        let choice = crate::app::recognition::choice_of(&p.repo_root, &p.models_root, lang, "Listening", &picked)?;
        return Ok(Engine::Local(choice, "tinyasr", None));
    }
    if picked == "fal" {
        let model = project.settings.cloud_model.trim().to_string();
        if model.is_empty() {
            return Err(t!("cloud-no-model-chosen", provider = "fal"));
        }
        return Ok(Engine::Fal(model));
    }
    if picked == "openrouter" {
        let model = if project.settings.cloud_model.trim().is_empty() { crate::engines::models::openrouter_model(&p.models_root, "asr") } else { project.settings.cloud_model.trim().to_string() };
        if model.is_empty() {
            return Err(t!("cloud-asr-no-model"));
        }
        return Ok(Engine::Cloud(model));
    }
    if let Some(progress) = progress {
        crate::app::recognition::ensure(&p.repo_root, &p.models_root, &picked, &|ev| progress(ev))?;
    }
    if let Some(obj) = sel.as_object_mut() {
        obj.insert("asr_engine".into(), json!(picked));
    }
    let choice = crate::engines::models::resolve_asr_choice(&p.repo_root, &p.models_root, &sel);
    match &choice {
        crate::engines::models::AsrChoice::TinyAsr(_) => Ok(Engine::Local(choice, "tinyasr", None)),
        crate::engines::models::AsrChoice::CrisperWhisper { .. } => {
            let plan = ServerPlan::for_choice(&choice)?;
            Ok(Engine::Local(choice, "whisper", plan))
        }
        _ if picked == "whisper" => Err(if for_lang { t!("listen-whisper-for-lang", lang = lang.to_string()) } else { t!("listen-whisper-missing") }),

        crate::engines::models::AsrChoice::Server { model, .. } => {
            let plan = ServerPlan::for_choice(&choice)?;
            if !plan.as_ref().ok_or("missing_contract")?.weights_present()? {
                return Err(t!("listen-gguf-missing", engine = model.name));
            }
            if !crate::engines::recognition::knows(model, lang) {
                return Err(t!("listen-gguf-lang", engine = model.name, lang = lang.to_string()));
            }
            Ok(Engine::Local(choice.clone(), if model.id == "nemotron" { "nemotron" } else if model.id.starts_with("gigaam") { "gigaam" } else { "parakeet" }, plan))
        }
    }
}

fn step(progress: &dyn Fn(Value), msg: String, pct: i64) {
    progress(json!({ "type": "progress", "stage": "listen", "msg": msg, "pct": pct }));
}

fn covered(spans: &[(f64, f64)], start: f64, end: f64) -> bool {
    let dur = (end - start).max(1e-3);
    spans.iter().map(|&(a, b)| (b.min(end) - a.max(start)).max(0.0)).sum::<f64>() / dur >= VOICE_MIN_COVER
}

/// Фильтр галлюцинаций Dub: текстовое правило находит кандидата, голос на интервале решает. По отделённому голосу
/// и диаризации звук — это голос, и кандидат остаётся помеченным; по сырой записи звук может быть музыкой, поэтому
/// сильный признак (титр, звук в скобках, текст без букв) скрывается по тексту. В тишине — скрывается всегда.
fn filter(lines: &mut [Line], rules: HallucinationRules, evidence: &str, spans: &[(f64, f64)]) -> usize {
    let mut hidden = 0;
    for l in lines.iter_mut() {
        let Some(kind) = hallucination_kind(&l.text, rules) else { continue };
        l.flag = Some(kind.as_str().to_string());
        l.evidence = Some(evidence.to_string());
        let hide = !covered(spans, l.start, l.end) || (evidence == "mix" && kind.is_strong());
        if hide {
            l.hidden = true;
            hidden += 1;
        }
    }
    hidden
}

/// Склейка обрывков одной фразы (как в Dub): тот же спикер, зазор меньше 0,35 с (перекрытие до 0,2 с), одна из
/// частей короче 1,6 с или из одного слова, вместе не длиннее реплики и 200 знаков. Помеченные фильтром не клеятся.
fn merge_short(lines: Vec<Line>) -> Vec<Line> {
    const GAP: f64 = 0.35;
    const OVERLAP: f64 = 0.2;
    const SHORT: f64 = 1.6;
    const MAX_CH: usize = 200;
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    for l in lines {
        if let Some(last) = out.last_mut() {
            let one_word = |x: &Line| x.text.split_whitespace().count() <= 1;
            let gap = l.start - last.end;
            let short = last.end - last.start < SHORT || l.end - l.start < SHORT || one_word(last) || one_word(&l);
            if last.flag.is_none()
                && l.flag.is_none()
                && last.speaker == l.speaker
                && last.timing == l.timing
                && gap > -OVERLAP
                && gap < GAP
                && short
                && l.end - last.start <= dub_asr::SEG_MAX_DUR
                && last.text.chars().count() + l.text.chars().count() < MAX_CH
            {
                last.text = format!("{} {}", last.text.trim_end(), l.text.trim_start()).trim().to_string();
                last.end = last.end.max(l.end);
                last.words.extend(l.words);
                last.approx |= l.approx;
                continue;
            }
        }
        out.push(l);
    }
    out
}

fn bare(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase().replace('ё', "е")
}

/// Исправления словаря по словам: «как услышал» (одно или несколько слов подряд) → «как правильно»; знаки
/// препинания по краям сохраняются, время нового слова — от первого до последнего заменённого.
pub fn apply_fixes(words: &mut Vec<Word>, fixes: &[Fix]) -> usize {
    let mut n = 0;
    for f in fixes {
        let heard: Vec<String> = f.heard.split_whitespace().map(bare).filter(|w| !w.is_empty()).collect();
        if heard.is_empty() || f.say.trim().is_empty() {
            continue;
        }
        let mut i = 0;
        while i + heard.len() <= words.len() {
            if (0..heard.len()).all(|k| bare(&words[i + k].text) == heard[k]) {
                let first = &words[i].text;
                let last = &words[i + heard.len() - 1].text;
                let lead: String = first.chars().take_while(|c| !c.is_alphanumeric()).collect();
                let tail: String = last.chars().rev().take_while(|c| !c.is_alphanumeric()).collect::<Vec<_>>().into_iter().rev().collect();
                let end = words[i + heard.len() - 1].end;
                let cut = words[i..i + heard.len()].iter().all(|w| w.cut);
                words[i] = Word { text: format!("{lead}{}{tail}", f.say.trim()), start: words[i].start, end, cut };
                words.drain(i + 1..i + heard.len());
                n += 1;
            }
            i += 1;
        }
    }
    n
}

fn join_words(words: &[Word]) -> String {
    dub_asr::join_text(words.iter().map(|w| w.text.as_str()))
}

/// Отделённый голос записи в 16 кГц (Roformer); ошибка — явная, без тихого перехода на сырую запись.
fn separate(p: &ListenPaths, plan: &Separation, src: &Path, work: &Path, progress: &dyn Fn(Value)) -> Result<PathBuf, String> {
    let hq = work.join("mix-44k.wav");
    crate::audio::media::extract_audio(src, &hq, 44_100, 2)?;
    let clean = work.join("vocals16.wav");
    plan.run(&p.repo_root, &p.models_root, &hq, progress, |res| {
        crate::audio::media::to_16k_mono(&res.vocals, &clean)
    })?;
    Ok(clean)
}

fn publish_tracks(stage: tempfile::TempDir, out: &Path, names: &[&str],
    commit: impl FnOnce() -> Result<Value, String>) -> Result<Value, String> {
    static PUBLISH: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PUBLISH.lock().map_err(|e| e.to_string())?;
    let mut moves = Vec::new();
    let result = (|| {
        for name in names {
            crate::jobs::check_cancelled()?;
            let dest = out.join(name);
            let backup = stage.path().join(format!("old-{name}"));
            if dest.try_exists().map_err(|e| e.to_string())? {
                if !dest.is_file() { return Err(format!("Not a file: {}", dest.display())); }
                std::fs::rename(&dest, &backup).map_err(|e| e.to_string())?;
                moves.push((backup, dest.clone()));
            }
            let source = stage.path().join(name);
            std::fs::rename(&source, &dest).map_err(|e| e.to_string())?;
            moves.push((dest, source));
        }
        crate::jobs::check_cancelled()?;
        commit()
    })();
    if let Err(error) = &result {
        for (from, to) in moves.into_iter().rev() {
            if let Err(e) = std::fs::rename(from, to) {
                return Err(format!("{error}; rollback: {e}; {}", stage.keep().display()));
            }
        }
    }
    result
}

/// Голос и остальное файла отдельно (Roformer) — FLAC в `out`: vocals.flac и instrumental.flac.
pub fn separate_to(repo_root: &Path, models_root: &Path, src: &Path, out: &Path, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let plan = Separation::capture(repo_root, models_root)?;
    separate_with(&plan, repo_root, models_root, src, out, progress)
}

pub(super) fn separate_with(plan: &Separation, repo_root: &Path, models_root: &Path, src: &Path, out: &Path,
    progress: &dyn Fn(Value)) -> Result<Value, String>
{
    step(progress, t!("listen-step-separate"), 10);
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let work = tempfile::Builder::new().prefix("separate-").tempdir_in(out).map_err(|e| e.to_string())?;
    let hq = work.path().join("mix-44k.wav");
    crate::audio::media::extract_audio(src, &hq, 44_100, 2)?;
    plan.run(repo_root, models_root, &hq, progress, |res| {
        crate::audio::media::encode_audio(&res.vocals, &work.path().join("vocals.flac"), "flac", false)?;
        crate::jobs::check_cancelled()?;
        crate::audio::media::encode_audio(&res.instrumental, &work.path().join("instrumental.flac"), "flac", false)
    })?;
    let result = publish_tracks(work, out, &["vocals.flac", "instrumental.flac"], || {
        Ok(json!({ "done": true, "vocals": out.join("vocals.flac"), "instrumental": out.join("instrumental.flac") }))
    })?;
    step(progress, t!("listen-step-done", lines = 0), 100);
    Ok(result)
}

fn diar_plan(p: &ListenPaths, root: &Path, profile: Option<&crate::engines::profiles::ProfileSelection>)
    -> Result<ServerPlan, String>
{
    let build = acpp::build_for(crate::engines::models::server_choice(&p.models_root, "diar_backend"))?;
    let plan = ServerPlan::new(&p.repo_root, root, build, acpp::DIAR, acpp::audio_snapshot(&p.repo_root)?)?;
    if let Some(profile) = profile {
        plan.check_profile(profile)?;
    }
    Ok(plan)
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeakerSnapshot {
    identity: String,
    samples: u32,
    turns: Vec<(u32, u32, i32)>,
}

fn speaker_checkpoint(
    work: &Path, identity: String, samples: u32, cancelled: &dyn Fn() -> bool,
    infer: impl FnOnce() -> Result<Vec<dub_asr::Turn>, String>,
) -> Result<Vec<dub_asr::Turn>, String> {
    use sha2::{Digest, Sha256};
    let checksum_for = |snapshot: &SpeakerSnapshot| -> Result<[u8; 32], String> {
        let payload = serde_json::to_vec(snapshot).map_err(|e| e.to_string())?;
        let mut checksum = [0; 32];
        checksum.copy_from_slice(&Sha256::digest(payload));
        Ok(checksum)
    };
    let path = work.join("diarization-v1.json");
    let restore = |snapshot: SpeakerSnapshot| {
        if snapshot.samples != samples || snapshot.identity != identity {
            return Err("diar: snapshot identity mismatch".to_string());
        }
        let mut previous = 0;
        let mut turns = Vec::with_capacity(snapshot.turns.len());
        for (start, end, speaker) in snapshot.turns {
            if start < previous || start >= end || end > samples || speaker < 0 {
                return Err("diar: invalid snapshot interval".into());
            }
            previous = start;
            turns.push(dub_asr::Turn { start: f64::from(start) / 16000.0, end: f64::from(end) / 16000.0, speaker });
        }
        Ok(turns)
    };
    if cancelled() { return Err("cancelled".into()); }
    match std::fs::read(&path) {
        Ok(bytes) => {
            let (checksum, snapshot): ([u8; 32], SpeakerSnapshot) =
                serde_json::from_slice(&bytes).map_err(|e| format!("diar: invalid snapshot: {e}"))?;
            if checksum != checksum_for(&snapshot)? {
                return Err("diar: damaged snapshot".into());
            }
            if snapshot.identity == identity {
                if cancelled() { return Err("cancelled".into()); }
                return restore(snapshot);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let turns = infer()?;
    if cancelled() { return Err("cancelled".into()); }
    let mut intervals = Vec::with_capacity(turns.len());
    for turn in turns {
        if !(turn.start >= 0.0 && turn.start < turn.end && turn.end <= f64::from(samples) / 16000.0) {
            return Err("diar: invalid interval".into());
        }
        intervals.push(((turn.start * 16000.0).round() as u32, (turn.end * 16000.0).round() as u32, turn.speaker));
    }
    let snapshot = SpeakerSnapshot { identity: identity.clone(), samples, turns: intervals };
    let checksum = checksum_for(&snapshot)?;
    let mut file = tempfile::NamedTempFile::new_in(work).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, &(checksum, &snapshot)).map_err(|e| e.to_string())?;
    let turns = restore(snapshot)?;
    if cancelled() { return Err("cancelled".into()); }
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(turns)
}

fn diarize(p: &ListenPaths, wav: &Path, work: &Path, speakers: u8, plan: Option<&ServerPlan>) -> Result<Vec<dub_asr::Turn>, String> {
    if speakers == 1 {
        return Ok(Vec::new());
    }
    let plan = plan.ok_or("diar: missing_contract")?;
    plan.wait()?;
    let build = plan.build;
    diarize_under_gate(
        plan.key(), speakers, crate::jobs::check_cancelled,
        |held| plan.open(held, None),
        || dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string()),
        |server, fixed| {
            tracing::info!("diarization: Nemotron 3 Diarization on audiocpp_server {}", crate::engines::models::build_name(build));
            let diarizer = dub_asr::Diarizer::Server { server: server.clone(), model: acpp::DIAR };
            let config = server.config();
            let model = config.models.iter().find(|m| m.id == acpp::DIAR).ok_or("diar: missing model")?;
            let digest = |path: &Path| speech_setup::sha256_file(path, &crate::jobs::cancelled)
                .map_err(|e| format!("{}: {e}", path.display()))?.ok_or_else(|| "cancelled".to_string());
            let voice = fixed.is_some().then(|| digest(&dub_faces::wespeaker_path(&p.models_root))).transpose()?;
            let continuous = fixed.is_some().then(dub_asr::continuous_diarization_enabled).transpose()?;
            let identity = json!([model, digest(&model.path)?, digest(wav)?, speakers, voice, continuous,
                digest(&config.exe)?, config.backend, config.device, plan.key()]).to_string();
            let samples = hound::WavReader::open(wav).map_err(|e| e.to_string())?.duration();
            speaker_checkpoint(work, identity, samples, &crate::jobs::cancelled, || {
                let turns = match fixed {
                    None => dub_asr::turns(wav, &diarizer, 0.8, 2.5),
                    Some((count, mut embedder)) => {
                        let mut embed = |samples: &[f32]| embedder.embed_samples(samples).map_err(|e| e.to_string());
                        dub_asr::turns_with_speaker_count(wav, &diarizer, count, &mut embed)
                    }
                }.map_err(|e| e.localize())?;
                use crate::app::hub::device;
                device::recognized(acpp::DIAR, device::observed(&server, acpp::DIAR));
                Ok(turns.turns)
            })
        },
        |server| acpp::defer_unload_one(server.clone(), acpp::DIAR),
    )
}

fn diarize_under_gate<S, E, T>(
    key: &str, speakers: u8, check_cancelled: impl Fn() -> Result<(), String>,
    resolve: impl FnOnce(&std::sync::MutexGuard<'_, ()>) -> Result<S, String>,
    load_embedder: impl FnOnce() -> Result<E, String>,
    turns: impl FnOnce(&S, Option<(usize, E)>) -> Result<T, String>,
    unload: impl FnOnce(&S),
) -> Result<T, String> {
    let held = crate::engines::asr::job_gate(key, &check_cancelled)?;
    let server = resolve(&held)?;
    let result = (|| {
        check_cancelled()?;
        let fixed = match speakers {
            0 => None,
            n => Some((usize::from(n), load_embedder()?)),
        };
        check_cancelled()?;
        turns(&server, fixed)
    })();
    unload(&server);
    let turns = result?;
    check_cancelled()?;
    Ok(turns)
}

#[derive(Clone, Copy)]
enum LocalPass<'a> {
    Full(&'a [dub_asr::Turn]),
    Preview,
    Interval,
}

pub(super) fn recognise_interval(p: &ListenPaths, project: &ListenProject, samples: &[f32], rate: u32) -> Result<Vec<Line>, String> {
    let s = &project.settings;
    check_profile_devices(s, false)?;
    let engine = if s.profiles.as_ref().is_some_and(|profiles| profiles.asr.is_some()) {
        ready_engine(p, project, &s.lang, &|_| {})?
    } else {
        engine_for(p, project, &s.lang, None)?
    };
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let wav = work.path().join("interval.wav");
    let pcm = crate::audio::wavio::to_16k(samples, rate);
    crate::audio::wavio::write_mono_f32(&wav, &pcm, 16000)?;
    let prompt = lp::whisper_prompt(project);
    let mut lines = match engine {
        Engine::Profile(selection) => {
            let heard = model_routes::recognise(p, &selection, &wav, &s.lang, prompt)?;
            local_lines(heard.segments, &[], s)
        }
        Engine::Local(choice, _, plan) => recognise_planned(p, &choice, plan, &wav, work.path(), s, LocalPass::Interval, prompt, &|_| {})?,
        _ => return Err("Cloud ranges unsupported".into()),
    };
    model_routes::align(p, s, &wav, &mut lines)?;
    check_profile_devices(s, false)?;
    Ok(lines)
}

/// Распознать по кускам, на которые запись режут паузы (Silero VAD): тишина не идёт в распознаватель, а длинная
/// запись не грузится в него целиком.
#[allow(clippy::too_many_arguments)]
fn recognise_by_pauses(
    p: &ListenPaths, choice: &crate::engines::models::AsrChoice, plan: Option<ServerPlan>,
    wav: &Path, work: &Path, lang: &str, vad: &crate::engines::vad::VadConfig,
    pass: LocalPass<'_>, progress: &dyn Fn(Value),
) -> Result<Vec<dub_asr::Segment>, String> {
    let detector = crate::engines::asr::HelperPlan::new(&p.models_root, "vad", &acpp_server::recognition::VAD)?;
    let lacking = detector.missing()?;
    match pass {
        LocalPass::Full(_) => crate::app::ensure_components(&p.repo_root, &lacking.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?,
        LocalPass::Preview if !lacking.is_empty() => return Err(format!("Missing VAD: {}", lacking.join(", "))),
        LocalPass::Preview => {}
        LocalPass::Interval => return Err("Unexpected VAD on selected interval".into()),
    }
    crate::jobs::check_cancelled()?;
    let mut reader = MonoReader::open(wav)?;
    let sr = reader.rate();
    if sr as usize != crate::engines::vad::SR {
        return Err(format!("{}: {sr} Hz, the speech finder takes {} Hz", wav.display(), crate::engines::vad::SR));
    }
    let windows = wav_windows::pause_windows(&mut reader, vad, crate::jobs::check_cancelled,
        |total, read| detector.probabilities_from(total, read))?;
    if windows.is_empty() {
        if matches!(pass, LocalPass::Preview) {
            return Ok(Vec::new());
        }
        return Err(t!("listen-no-speech", threshold = format!("{:.2}", vad.threshold)));
    }
    let mut asr = planned_engine(choice, None, plan, lang)?;
    let mut all = Vec::new();
    let piece = work.join("piece.wav");
    for (k, &(a, b)) in windows.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        step(progress, t!("listen-step-asr-piece", n = (k + 1) as i64, total = windows.len() as i64), 45 + (k * 40 / windows.len().max(1)) as i64);
        all.extend(wav_windows::transcribe_piece(&mut reader, a, b, &piece,
            |path| asr.transcribe(path, lang).map_err(|e| e.localize()))?);
    }
    Ok(all)
}

#[allow(clippy::too_many_arguments)]
fn recognise_local(
    p: &ListenPaths, choice: &crate::engines::models::AsrChoice, wav: &Path, work: &Path,
    s: &lp::Settings, pass: LocalPass<'_>, prompt: Option<String>, progress: &dyn Fn(Value),
) -> Result<Vec<Line>, String> {
    let plan = ServerPlan::for_choice(choice)?;
    if let Some(profile) = s.profiles.as_ref().and_then(|profiles| profiles.asr.as_ref()) {
        plan.as_ref().ok_or("missing_contract")?.check_profile(profile)?;
    }
    recognise_planned(p, choice, plan, wav, work, s, pass, prompt, progress)
}

#[allow(clippy::too_many_arguments)]
fn recognise_planned(
    p: &ListenPaths, choice: &crate::engines::models::AsrChoice, plan: Option<ServerPlan>, wav: &Path, work: &Path,
    s: &lp::Settings, pass: LocalPass<'_>, prompt: Option<String>, progress: &dyn Fn(Value),
) -> Result<Vec<Line>, String> {
    let lang = if s.lang.is_empty() { "auto" } else { s.lang.as_str() };
    // Project corrections are applied after timing, not passed as a Whisper
    // decoder prompt to the TinyASR model in audio.cpp.
    let prompt = if matches!(choice, crate::engines::models::AsrChoice::TinyAsr(_)) { None } else { prompt };
    let segments = match choice {
        crate::engines::models::AsrChoice::Server { model, .. }
            if model.id == acpp::ULTRA && !matches!(pass, LocalPass::Interval) =>
        {
            recognise_by_pauses(p, choice, plan, wav, work, lang, &s.vad, pass, progress)?
        }
        _ => planned_engine(choice, prompt, plan, lang)?.transcribe(wav, lang).map_err(|e| e.localize())?,
    };
    let turns = match pass {
        LocalPass::Full(turns) => turns,
        LocalPass::Preview | LocalPass::Interval => &[],
    };
    Ok(local_lines(segments, turns, s))
}

fn local_lines(segments: Vec<dub_asr::Segment>, turns: &[dub_asr::Turn], s: &lp::Settings) -> Vec<Line> {
    let profile = s.profiles.as_ref().and_then(|profiles| profiles.asr.as_ref());
    let suppress = profile.is_some_and(|profile| matches!(profile.request.get("return_timestamps"),
        Some(crate::engines::profiles::Parameter::Flag(false))));
    dub_asr::split_at_speaker_turns(segments, turns)
        .into_iter()
        .map(|(s, spk)| {
            let words: Vec<Word> = s.words.iter().map(|w| Word { text: w.word.trim().to_string(), start: w.start, end: w.end, cut: false }).filter(|w| !w.text.is_empty()).collect();
            let text = if words.is_empty() { s.text.trim().to_string() } else { join_words(&words) };
            let approx = words.is_empty() || suppress;
            let timing = if suppress || (words.is_empty() && s.end <= s.start) { Timing::None }
                else if words.is_empty() { Timing::Segment } else { Timing::Word };
            let words = if suppress { Vec::new() } else if approx && profile.is_none() {
                lp::spread_words(&text, s.start, s.end)
            } else { words };
            Line { start: s.start, end: s.end, speaker: spk.max(0).to_string(), text, words, approx, timing: Some(timing), ..Default::default() }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn recognise(p: &ListenPaths, engine: &Engine, wav: &Path, work: &Path, s: &lp::Settings, turns: &[dub_asr::Turn],
    prompt: Option<String>, progress: &dyn Fn(Value), detected_lang: &mut Option<String>) -> Result<Vec<Line>, String> {
    let lang = if s.lang.is_empty() { "auto" } else { s.lang.as_str() };
    let mut lines = match engine {
        Engine::Profile(selection) => {
            let heard = model_routes::recognise(p, selection, wav, &s.lang, prompt)?;
            *detected_lang = heard.detected_language;
            local_lines(heard.segments, turns, s)
        }
        Engine::Local(choice, _, plan) => recognise_planned(p, choice, plan.clone(), wav, work, s, LocalPass::Full(turns), prompt, progress)?,
        Engine::Fal(model) => {
            let packed = work.join("upload.mp3");
            crate::audio::media::encode_audio(wav, &packed, "mp3", false)?;
            let handle = work.join("cloud-asr.json");
            let pid = work.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let run = crate::app::remote::Run { repo_root: &p.repo_root, models_root: &p.models_root, project: &pid, task: vs_providers::Task::Transcribe, handle_file: &handle };
            let (text, _) = crate::app::remote::transcribe(&run, model, &packed, lang)?;
            let end = crate::audio::media::duration(wav)?;
            vec![Line { start: 0.0, end, speaker: "0".into(), words: lp::spread_words(text.trim(), 0.0, end), text: text.trim().to_string(), approx: true, ..Default::default() }]
        }
        Engine::Cloud(model) => {
            let key = crate::engines::models::openrouter_key().ok_or_else(|| t!("cloud-asr-no-key"))?;
            crate::app::costs::check_limit(&p.repo_root, &p.models_root, None)?;
            let packed = work.join("upload.mp3");
            crate::audio::media::encode_audio(wav, &packed, "mp3", false)?;
            let audio = std::fs::read(&packed).map_err(|e| format!("{}: {e}", packed.display()))?;
            let client = dub_llm::openrouter::OpenRouter::new(Some(key)).map_err(|e| t!("cloud-asr-failed", error = format!("{e:#}")))?;
            let heard = client.transcribe(model, &audio, "mp3", lang).map_err(|e| t!("cloud-asr-failed", error = format!("{e:#}")))?;
            let pid = work.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            crate::app::costs::record(&p.repo_root, crate::app::costs::Spent { at: chrono::Utc::now().timestamp_millis(), day: chrono::Local::now().format("%Y-%m-%d").to_string(), project: pid, provider: "openrouter".into(), model: model.clone(), task: "transcribe".into(), cost_source: "unknown".into(), origin: crate::app::current_actor(), ..Default::default() });
            let timing = if heard.segments.is_empty() { Timing::None } else { Timing::Segment };
            let mut segments: Vec<(f64, f64, String)> = heard.segments.into_iter().map(|s| (s.start, s.end, s.text)).collect();
            if segments.is_empty() {
                if heard.text.trim().is_empty() {
                    return Err(t!("cloud-asr-empty"));
                }
                let end = heard.duration.unwrap_or_else(|| crate::audio::media::duration(wav).unwrap_or(0.0));
                segments.push((0.0, end.max(0.1), heard.text));
            }
            segments
                .into_iter()
                .map(|(start, end, text)| {
                    let spk = if turns.is_empty() { 0 } else { dub_asr::speaker_for_overlap(start, end, turns).max(0) };
                    Line { start, end, speaker: spk.to_string(), words: lp::spread_words(text.trim(), start, end), text: text.trim().to_string(), approx: true, timing: Some(timing.clone()), ..Default::default() }
                })
                .collect()
        }
    };
    if matches!(engine, Engine::Fal(_)) {
        for line in &mut lines {
            line.timing = Some(Timing::None);
        }
    }
    Ok(lines)
}

// The default TinyASR route is a preference, not a saved pin. Resolve only
// after language detection and never change explicit project or studio choices.
fn file_engine(p: &ListenPaths, project: &ListenProject, lang: &str, selection: Option<&Value>,
    progress: &dyn Fn(Value)) -> Result<Engine, String> {
    let Some(saved) = selection else { return ready_engine(p, project, lang, progress) };
    if let Some(choice) = crate::app::recognition::automatic_file_choice(
        &p.repo_root, &p.models_root, saved, &project.settings.engine, lang,
    ) {
        use crate::engines::models::AsrChoice;
        let tag = match &choice {
            AsrChoice::TinyAsr(_) => return Ok(Engine::Local(choice, "tinyasr", None)),
            AsrChoice::CrisperWhisper { .. } => "whisper",
            AsrChoice::Server { model, .. } if model.id.starts_with("gigaam") => "gigaam",
            AsrChoice::Server { model, .. } if model.id == "nemotron" => "nemotron",
            AsrChoice::Server { .. } => "parakeet",
        };
        let plan = ServerPlan::for_choice(&choice)?.ok_or("missing_contract")?;
        return Ok(Engine::Local(choice, tag, Some(plan)));
    }
    let engine = ready_engine(p, project, lang, progress)?;
    if !matches!(engine, Engine::Local(_, "tinyasr", _)) { return Err("selection_changed".into()); }
    Ok(engine)
}

/// Распознать запись проекта заново (прежний транскрипт заменяется; имена спикеров по ключам сохраняются).
pub fn transcribe(p: &ListenPaths, pid: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let (project, revision) = super::storage::snapshot(&p.workspace, pid)?;
    transcribe_snapshot(p, pid, project, revision, progress)
}

pub(super) fn transcribe_snapshot(p: &ListenPaths, pid: &str, project: ListenProject, revision: u64, progress: &dyn Fn(Value)) -> Result<Value, String> {
    recognize(p, pid, project, Some(revision), progress)
}

pub(super) fn recognize(p: &ListenPaths, pid: &str, mut project: ListenProject, revision: Option<u64>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let source = range_asr::Source::read(&p.workspace, pid, &project)?;
    let src = source.path.clone();
    let mut s = project.settings.clone();
    check_profile_devices(&s, true)?;
    let separation = s.separate.then(|| Separation::capture(&p.repo_root, &p.models_root)).transpose()?;
    let diar_profile = s.profiles.as_ref().and_then(|profiles| profiles.diar.as_ref());
    if diar_profile.is_some() && s.speakers == 1 {
        return Err("diar: disabled by speakers=1".into());
    }
    let custom_diar = diar_profile.map(|profile| model_routes::slotted(profile, "diar")).transpose()?.unwrap_or(false);
    let pinned = diar_profile.filter(|_| !custom_diar).map(|profile| model_routes::diar(p, profile)).transpose()?;
    // Auto file language is determined from the recording, not the UI. Don't
    // require the UI-language package before the detected language is known.
    let selection = s.profiles.as_ref().is_none_or(|profiles| profiles.asr.is_none())
        .then(|| crate::engines::models::try_load_selection(&p.models_root))
        .transpose().map_err(|e| e.to_string())?
        .filter(|sel| crate::app::recognition::tinyasr_requested(sel, &s.engine));
    let native = selection.is_some();
    let auto_tiny = native && matches!(s.lang.as_str(), "" | "auto");
    let prepared = (!auto_tiny).then(|| file_engine(p, &project, &s.lang, selection.as_ref(), progress)).transpose()?;
    crate::engines::tts_host::make_room(&p.models_root);
    let diar = s.speakers != 1;
    let diar_server = (diar && !custom_diar)
        .then(|| diar_plan(p, &pinned.as_ref().unwrap_or(p).models_root, diar_profile)).transpose()?;
    if !native || diar || s.separate {
        crate::app::ensure_job_components(&p.repo_root, &p.models_root, s.speakers > 1 && !custom_diar, diar && diar_profile.is_none(), &|ev| progress(ev))?;
    }
    let mut extra = Vec::new();

    if s.denoise {
        extra.push("dpdfnet");
    }
    crate::app::ensure_components(&p.repo_root, &extra, &|ev| progress(ev))?;
    if diar && !custom_diar && !pinned.as_ref().unwrap_or(p).sortformer_onnx.is_file() {
        return Err(t!("listen-diar-missing"));
    }
    let work = crate::listening::project_dir(&p.workspace, pid).join("work");
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let stage = separation.as_ref().map(|_| tempfile::tempdir_in(&work)).transpose().map_err(|e| e.to_string())?;
    let audio_work = stage.as_ref().map_or(work.as_path(), |dir| dir.path());
    step(progress, t!("listen-step-audio"), 2);
    let src = if s.denoise {
        step(progress, t!("listen-step-denoise"), 4);
        let out = audio_work.join("denoised48.wav");
        let limit = (s.denoise_db > 0.0).then_some(s.denoise_db as f32);
        crate::engines::denoise::denoise_file(&p.models_root, &src, &out, limit, &|f| step(progress, t!("listen-step-denoise"), 4 + (f * 4.0) as i64))?;
        out
    } else {
        src
    };
    let mix = audio_work.join("audio16.wav");
    crate::audio::media::to_16k_mono(&src, &mix)?;
    let mut detected_lang = None;
    let mut engine = if let Some(engine) = prepared { engine } else {
        let helper = crate::engines::asr::HelperPlan::new(&p.models_root, "langid", &acpp_server::recognition::LANGID)?;
        let missing = helper.missing()?;
        if !missing.is_empty() {
            crate::app::ensure_components(&p.repo_root, &missing.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?;
        }
        let lang = crate::app::recognition::spoken_language(&p.models_root, &mix,
            &crate::app::component_sessions::tinyasr::languages(), "")?
            .ok_or_else(|| t!("voice-reference-language-needed"))?;
        step(progress, t!("listen-step-langid", lang = lang.to_uppercase()), 7);
        detected_lang = Some(lang.clone());
        s.lang = lang;
        file_engine(p, &project, &s.lang, selection.as_ref(), progress)?
    };
    let studio_model = match &engine {
        Engine::Local(crate::engines::models::AsrChoice::Server { model, .. }, _, _)
            if matches!(s.lang.as_str(), "" | "auto") =>
        {
            Some(*model)
        }
        _ => None,
    };
    if let Some(model) = studio_model {
        let helper = crate::engines::asr::HelperPlan::new(&p.models_root, "langid", &acpp_server::recognition::LANGID)?;
        let missing = helper.missing()?;
        if !missing.is_empty() {
            crate::app::ensure_components(&p.repo_root, &missing.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?;
        }
        if let Some(lang) = crate::app::recognition::spoken_language(&p.models_root, &mix, model.languages, "")? {
            step(progress, t!("listen-step-langid", lang = lang.to_uppercase()), 7);
            if !crate::engines::recognition::knows(model, &lang) {
                if !s.engine.is_empty() || s.profiles.as_ref().is_some_and(|profiles| profiles.asr.is_some()) {
                    return Err(t!("listen-gguf-lang", engine = model.name, lang = lang));
                }
                let mut routed = project.clone();
                routed.settings.engine = "whisper".into();
                engine = ready_engine(p, &routed, &lang, progress)?;
            }
            detected_lang = Some(lang.clone());
            s.lang = lang;
        }
    }
    let clean = if let Some(plan) = &separation {
        step(progress, t!("listen-step-separate"), 8);
        Some(separate(p, plan, &src, audio_work, progress)?)
    } else {
        None
    };
    let wav = clean.clone().unwrap_or_else(|| mix.clone());
    let turns = if diar {
        step(progress, t!("listen-step-diarize"), 30);
        if custom_diar {
            model_routes::turns(p, diar_profile.ok_or("route_missing")?, &wav, s.speakers)?
        } else {
            diarize(p, &wav, &work, s.speakers, diar_server.as_ref())?
        }
    } else {
        Vec::new()
    };
    step(progress, t!("listen-step-asr"), 45);
    let prompt = lp::whisper_prompt(&project);
    let mut lines = recognise(p, &engine, &wav, &work, &s, &turns, prompt, progress, &mut detected_lang)?;
    check_profile_devices(&s, true)?;
    model_routes::align(p, &s, &wav, &mut lines)?;
    check_profile_devices(&s, true)?;
    let mut hidden = 0;
    if s.filter {
        step(progress, t!("listen-step-filter"), 85);
        let rules = if matches!(engine, Engine::Local(_, "whisper", _)) { HallucinationRules::Whisper } else { HallucinationRules::CaseAware };
        let (evidence, spans) = if let Some(c) = &clean {
            ("vocals", active_spans(c)?)
        } else if !turns.is_empty() {
            ("diarization", turns.iter().map(|t| (t.start, t.end)).collect())
        } else {
            ("mix", active_spans(&mix)?)
        };
        hidden = filter(&mut lines, rules, evidence, &spans);
    }
    let mut lines = merge_short(lines);
    for (i, l) in lines.iter_mut().enumerate() {
        l.id = format!("l{i}");
        if !project.fixes.is_empty() && apply_fixes(&mut l.words, &project.fixes) > 0 {
            l.text = join_words(&l.words);
        }
    }
    let mut speakers = BTreeMap::new();
    for l in &lines {
        if !speakers.contains_key(&l.speaker) {
            let n = l.speaker.parse::<i64>().unwrap_or(0) + 1;
            let name = project.speakers.get(&l.speaker).cloned().unwrap_or_else(|| t!("listen-speaker-n", n = n));
            speakers.insert(l.speaker.clone(), name);
        }
    }
    let by = match &engine {
        Engine::Profile(selection) => selection.route_id.clone(),
        Engine::Local(crate::engines::models::AsrChoice::CrisperWhisper { .. }, _, _) => "whisper:crisperwhisper-2.0-turbo".to_string(),
        Engine::Local(_, tag, _) => tag.to_string(),
        Engine::Cloud(model) => format!("openrouter:{model}"),
        Engine::Fal(model) => format!("fal:{model}"),
    };
    project.duration = crate::audio::media::duration(&mix).unwrap_or(project.duration);
    project.speakers = speakers;
    let by = s.profiles.as_ref().and_then(|profiles| profiles.asr.as_ref())
        .map_or(by, |profile| profile.route_id.clone());
    project.made = Some(Made { by, at: crate::platform::time::unix_seconds(), lang: s.lang.clone(),
        detected_lang, profiles: s.profiles.clone(), separated: clean.is_some(), hidden });
    let commit = || {
        if let Some(plan) = &separation { plan.check(&p.repo_root, &p.models_root)?; }
        if let Some(rev) = revision {
            return publish(p, pid, project, rev, &source, lines, progress);
        }
        project.lines = lines;
        model_routes::verify_packages(p, &project, project.settings.profiles.as_ref().and_then(|s| s.diar.as_ref()))?;
        quick_result(&project)
    };
    match stage {
        Some(stage) => publish_tracks(stage, &work, &["audio16.wav", "vocals16.wav"], commit),
        None => commit(),
    }
}

fn quick_result(project: &ListenProject) -> Result<Value, String> {
    let opts = super::export::Opts { speakers: false, times: false, rules: None, digits: false };
    Ok(json!({ "text": super::export::render(project, "txt", &opts)? }))
}

#[test]
fn quick_text_returns_only_text() {
    let mut project = ListenProject::new("private", "source.wav", "private.wav");
    project.lines.push(Line { text: "Hello".into(), end: 1.0, ..Line::default() });
    let result = quick_result(&project).unwrap();
    assert_eq!(result.as_object().unwrap().len(), 1);
    assert_eq!(result["text"], "Hello\n");
}

pub(super) fn publish(p: &ListenPaths, pid: &str, mut project: ListenProject, revision: u64,
    source: &range_asr::Source, lines: Vec<Line>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let hidden = lines.iter().filter(|l| l.hidden).count();
    let count = lines.len();
    project.lines = lines;
    let speaker_count = project.speakers.len();
    model_routes::verify_packages(p, &project, project.settings.profiles.as_ref().and_then(|s| s.diar.as_ref()))?;
    model_routes::verify(&p.workspace, pid, revision, project.recognition_generation, source)?;
    super::storage::commit_recognition(&p.workspace, pid, revision, project)?;
    step(progress, t!("listen-step-done", lines = count as i64), 100);
    Ok(json!({ "pid": pid, "lines": count, "speakers": speaker_count, "hidden": hidden }))
}

/// Монтаж по тексту: запись без отмеченных слов — новый проект Listening с FLAC-записью и теми же строками на
/// сдвинутых таймкодах. Исходный проект и его запись не меняются.
pub fn cut(p: &ListenPaths, pid: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::listening::load(&p.workspace, pid)?;
    let src = crate::listening::source_path(&p.workspace, pid, &project)?;
    let cuts = project.cut_ranges();
    if cuts.is_empty() {
        return Err(t!("listen-nothing-marked"));
    }
    step(progress, t!("listen-step-cut", n = cuts.len() as i64), 10);
    let work = crate::listening::project_dir(&p.workspace, pid).join("work");
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let wav = work.join("audio16.wav");
    if !wav.is_file() {
        crate::audio::media::to_16k_mono(&src, &wav)?;
    }
    let mut reader = MonoReader::open(&wav)?;
    let cuts = cuts.iter().map(|&(a, b)| wav_windows::snap_cut(&mut reader, a, b)).collect::<Result<Vec<_>, _>>()?;
    crate::jobs::check_cancelled()?;
    let cuts = lp::merge_ranges(cuts);
    let total = crate::audio::media::duration(&src)?;
    let keep = lp::keep_ranges(&cuts, total);
    if keep.is_empty() {
        return Err(t!("listen-cut-everything"));
    }
    let new_pid = crate::platform::ids::new_id();
    let dir = crate::listening::project_dir(&p.workspace, &new_pid);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let out = dir.join("source.flac");
    if let Err(e) = crate::audio::media::keep_audio_ranges(&src, &out, &keep) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let mut edited = ListenProject::new(&t!("listen-cut-name", name = project.name.clone()), "source.flac", &project.name);
    edited.duration = keep.iter().map(|(a, b)| b - a).sum();
    edited.settings = project.settings.clone();
    edited.speakers = project.speakers.clone();
    edited.fixes = project.fixes.clone();
    edited.made = project.made.clone();
    for l in &project.lines {
        let words: Vec<Word> = l.words.iter().filter(|w| !w.cut).map(|w| Word { text: w.text.clone(), start: lp::remap(w.start, &cuts), end: lp::remap(w.end, &cuts), cut: false }).collect();
        if words.is_empty() && !l.words.is_empty() {
            continue;
        }
        let (start, end) = match (words.first(), words.last()) {
            (Some(a), Some(b)) => (a.start, b.end),
            _ => (lp::remap(l.start, &cuts), lp::remap(l.end, &cuts)),
        };
        let text = if words.len() == l.words.len() { l.text.clone() } else { join_words(&words) };
        edited.lines.push(Line { id: format!("l{}", edited.lines.len()), start, end, text, words, ..l.clone() });
    }
    crate::listening::save(&p.workspace, &new_pid, &edited)?;
    step(progress, t!("listen-step-cut-done"), 100);
    Ok(json!({ "pid": new_pid, "removed": cuts.iter().map(|(a, b)| b - a).sum::<f64>() }))
}

/// Окно поиска тихой точки вокруг метки границы: метки слов у распознавателя чаще запаздывают, поэтому назад
/// окно шире.
const SNAP_BEFORE: f64 = 0.25;
const SNAP_AFTER: f64 = 0.05;
const SNAP_FRAME: f64 = 0.01;
/// Насколько тише звука на метке должно быть место, куда сдвигается граница.
const SNAP_QUIETER_DB: f64 = 6.0;

/// Середина самого тихого участка записи в [t - before, t + after] (RMS по 10 мс; участок — кадры не громче
/// минимума на 1 дБ подряд); из нескольких таких — ближайший к метке. Нет места заметно тише метки — сама метка.
fn quietest(samples: &[f32], sr: u32, t: f64, before: f64, after: f64) -> f64 {
    let total = samples.len() as f64 / sr.max(1) as f64;
    let (lo, hi) = ((t - before).max(0.0), (t + after).min(total));
    quietest_in(samples, 0, sr, t, lo, hi)
}

fn quietest_in(samples: &[f32], offset: usize, sr: u32, t: f64, lo: f64, hi: f64) -> f64 {
    let frame = ((sr as f64 * SNAP_FRAME) as usize).max(1);
    let mut frames: Vec<(f64, f64)> = Vec::new();
    let mut at = lo;
    while at + SNAP_FRAME <= hi + 1e-9 {
        // Round on the original timeline before translating to the local buffer.
        let i = ((at * sr as f64) as usize - offset).min(samples.len());
        let chunk = &samples[i..(i + frame).min(samples.len())];
        if !chunk.is_empty() {
            let energy = chunk.iter().map(|x| x * x).sum::<f32>() as f64 / chunk.len() as f64;
            frames.push((at + SNAP_FRAME / 2.0, 10.0 * (energy + 1e-12).log10()));
        }
        at += SNAP_FRAME;
    }
    let Some(floor) = frames.iter().map(|f| f.1).reduce(f64::min) else { return t };
    let at_label = frames.iter().min_by(|x, y| (x.0 - t).abs().total_cmp(&(y.0 - t).abs())).map_or(floor, |f| f.1);
    if floor > at_label - SNAP_QUIETER_DB {
        return t;
    }
    let mut best: Option<(f64, f64)> = None;
    let mut k = 0;
    while k < frames.len() {
        if frames[k].1 > floor + 1.0 {
            k += 1;
            continue;
        }
        let first = k;
        while k + 1 < frames.len() && frames[k + 1].1 <= floor + 1.0 {
            k += 1;
        }
        let mid = (frames[first].0 + frames[k].0) / 2.0;
        if best.is_none_or(|(_, d)| (mid - t).abs() < d) {
            best = Some((mid, (mid - t).abs()));
        }
        k += 1;
    }
    best.map_or(t, |(m, _)| m)
}

/// Границы выреза — в тишину рядом с метками слов, чтобы не оставались хвосты слов и не съедались соседние.
fn snap_cut(samples: &[f32], sr: u32, a: f64, b: f64) -> (f64, f64) {
    let a2 = quietest(samples, sr, a, SNAP_BEFORE, SNAP_AFTER);
    let b2 = quietest(samples, sr, b, SNAP_BEFORE, SNAP_AFTER);
    if b2 - a2 > SNAP_FRAME * 2.0 { (a2, b2) } else { (a, b) }
}

/// Проверка озвучки по эталонному тексту: что распознано против того, что задумано, по словам.
/// Выравнивание по известному тексту: слова эталона берут время услышанных слов (`word_align` Dub), строки — по
/// предложениям эталона, спикер строки — тот, чьи строки распознавания больше всего с ней пересекаются.
pub fn align_to_text(project: &ListenProject, reference: &str) -> Vec<Line> {
    let heard: Vec<(String, f64, f64)> = project.shown().flat_map(|l| l.words.iter().filter(|w| !w.cut).map(|w| (w.text.clone(), w.start, w.end))).collect();
    let written: Vec<&str> = reference.split_whitespace().collect();
    let end = project.duration.max(heard.last().map_or(0.0, |w| w.2));
    let times = dub_captions::word_align::align_words(&written, &heard, heard.first().map_or(0.0, |w| w.1), end);
    let mut lines: Vec<Line> = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    for (k, (w, (a, z))) in written.iter().zip(times).enumerate() {
        words.push(Word { text: w.to_string(), start: a, end: z, cut: false });
        let closes = w.ends_with(['.', '!', '?', '…']) || w.ends_with(".»") || w.ends_with("!»") || w.ends_with("?»") || k + 1 == written.len();
        if closes {
            let (start, stop) = (words[0].start, words.last().map_or(a, |x| x.end));
            let speaker = project
                .shown()
                .map(|l| (l.speaker.as_str(), (l.end.min(stop) - l.start.max(start)).max(0.0)))
                .fold(std::collections::BTreeMap::<&str, f64>::new(), |mut m, (s, o)| {
                    *m.entry(s).or_default() += o;
                    m
                })
                .into_iter()
                .max_by(|x, y| x.1.total_cmp(&y.1))
                .map_or_else(|| "0".to_string(), |(s, _)| s.to_string());
            lines.push(Line { id: format!("l{}", lines.len()), start, end: stop, speaker, text: join_words(&words), words: std::mem::take(&mut words), ..Default::default() });
        }
    }
    lines
}

pub fn check_reference(project: &ListenProject, reference: &str) -> Result<Value, String> {
    let heard = dub_asr::join_text(project.shown().map(|l| l.text.as_str()));
    let language = project.made.as_ref().map(|made| made.lang.as_str())
        .filter(|lang| !matches!(*lang, "" | "auto"))
        .unwrap_or(&project.settings.lang);
    let lang = crate::text::prep::block_lang(reference, language);
    let (reference, heard) = crate::audio::qc::said_alike(reference, &heard, &lang)?;
    let e = crate::audio::qc::normalize_in(&reference, &lang);
    let h = crate::audio::qc::normalize_in(&heard, &lang);
    let ops = crate::audio::qc::word_diff(&e, &h);
    let errors = ops.iter().filter(|o| o.op != "same").count();
    let wer = if e.is_empty() { if h.is_empty() { 0.0 } else { 1.0 } } else { errors as f64 / e.len() as f64 };
    Ok(json!({ "words": e.len(), "wer": wer, "ops": ops }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eng_speakers_overlap_resume_and_export() {
        use crate::listening::export::{render, Opts};
        let stream = concat!(
            "data: {\"sample_rate\":16000,\"speaker_turns\":[]}\n\n",
            "data: {\"model\":\"nemotron-diar\",\"sample_rate\":16000,\"speaker_turns\":[",
            "{\"speaker_id\":\"speaker_1\",\"start_sample\":48000,\"end_sample\":112000},",
            "{\"speaker_id\":\"speaker_0\",\"start_sample\":16000,\"end_sample\":64000}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw = acpp_server::SpeakerTurn::read_sse(stream.as_bytes(), acpp::DIAR).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let input = raw.into_iter().map(|t| dub_asr::Turn {
            start: t.start, end: t.end, speaker: t.speaker as i32,
        }).collect::<Vec<_>>();
        speaker_checkpoint(dir.path(), acpp::DIAR.into(), 112000, &|| false,
            || Ok(dub_asr::merge_turns(&input, 0.8, 2.5).turns)).unwrap();
        let turns = speaker_checkpoint(dir.path(), acpp::DIAR.into(), 112000, &|| false, || panic!()).unwrap();
        assert_eq!((turns[0].end, turns[1].start), (4.0, 3.0));
        let mut project = ListenProject::new("test", "source.wav", "");
        project.speakers.insert("0".into(), "Anna".into());
        project.speakers.insert("1".into(), "Ben".into());
        let segment = |start, end, text: &str| dub_asr::Segment { start, end, text: text.into(), words: vec![] };
        project.lines = local_lines(vec![segment(1.0, 3.0, "Hello"), segment(4.0, 7.0, "Hi")], &turns, &project.settings);
        let reopened = serde_json::from_slice(&serde_json::to_vec(&project).unwrap()).unwrap();
        let opts = Opts { speakers: true, times: true, rules: None, digits: false };
        assert_eq!(render(&reopened, "srt", &opts).unwrap(),
            "1\n00:00:01,000 --> 00:00:03,000\nAnna: Hello\n\n2\n00:00:04,000 --> 00:00:07,000\nBen: Hi\n");
        assert!(render(&reopened, "vtt", &opts).unwrap().contains("<v Ben>Hi"));
        assert!(render(&reopened, "ass", &opts).unwrap().contains("0:00:04.00,0:00:07.00,Default,Ben"));
        assert!(acpp_server::SpeakerTurn::read_sse(stream.as_bytes(), "nemotron_3_diar_q8_0").is_err());
        assert!(acpp_server::SpeakerTurn::read_sse(stream.split("data: [DONE]").next().unwrap().as_bytes(), acpp::DIAR).is_err());
    }

    #[test]
    fn eng_speakers_sse_replaces_boundaries_and_rejects_corruption() {
        let first = json!({"model":acpp::DIAR, "sample_rate":16000, "speaker_turns":[
            {"speaker_id":"speaker_0", "start_sample":160, "end_sample":1600}
        ]});
        let read = |next: &Value| {
            let data = format!("data: {first}\n\ndata: {next}\n\ndata: [DONE]\n\n");
            acpp_server::SpeakerTurn::read_sse(data.as_bytes(), acpp::DIAR)
        };
        let mut corrected = first.clone();
        corrected["speaker_turns"][0]["end_sample"] = json!(800);
        let turns = read(&corrected).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!((turns[0].start, turns[0].end), (0.01, 0.05));
        for (key, value) in [("sample_rate", json!(8000)), ("speaker_turns", Value::Null),
            ("model", json!("nemotron_3_diar_q8_0")), ("error", json!("cancelled"))] {
            let mut invalid = corrected.clone();
            invalid[key] = value;
            assert!(read(&invalid).is_err(), "{key}");
        }
        for (key, value) in [("start_sample", json!(-1)), ("end_sample", json!(160)),
            ("confidence", json!(1.1)), ("speaker_id", json!("speaker_8"))] {
            let mut invalid = corrected.clone();
            invalid["speaker_turns"][0][key] = value;
            assert!(read(&invalid).is_err(), "{key}");
        }
    }

    #[test]
    fn eng_speakers_cancel_retry_wrong_model_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        let stop = std::cell::Cell::new(false);
        let cancelled = || stop.get();
        let attempt = speaker_checkpoint(dir.path(), "A".into(), 16000, &cancelled, || {
            stop.set(true);
            Ok(vec![])
        });
        assert_eq!(attempt.unwrap_err(), "cancelled");
        stop.set(false);
        speaker_checkpoint(dir.path(), "A".into(), 16000, &cancelled, || Ok(vec![])).unwrap();
        let other = speaker_checkpoint(dir.path(), "B".into(), 16000, &cancelled, || Err("new inference".into()));
        assert_eq!(other.unwrap_err(), "new inference");
        let path = dir.path().join("diarization-v1.json");
        let damaged = std::fs::read_to_string(&path).unwrap().replace("16000", "16001");
        std::fs::write(path, damaged).unwrap();
        let result = speaker_checkpoint(dir.path(), "A".into(), 16000, &cancelled, || panic!());
        assert_eq!(result.unwrap_err(), "diar: damaged snapshot");
    }
    use crate::engines::asr::test_recognition;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;

    #[test]
    fn reference_uses_one_language_for_numbers_accents_and_visible_lines() {
        let mut project = ListenProject::default();
        project.lines = vec![
            Line { text: "три елки".into(), ..Default::default() },
            Line { text: "hidden".into(), hidden: true, ..Default::default() },
        ];
        project.made = Some(Made { lang: "auto".into(), ..Default::default() });
        for lang in ["auto", "", "ru"] {
            project.settings.lang = lang.into();
            let report = check_reference(&project, "3 ё\u{301}лки").unwrap();
            assert_eq!(report["words"], 2);
            assert_eq!(report["wer"], 0.0);
            let ops = report["ops"].as_array().unwrap();
            assert_eq!(ops.len(), 2);
            assert!(ops.iter().all(|op| op["op"] == "same"));
        }
        project.settings.lang = "zh".into();
        project.lines[0].text = "你好".into();
        let report = check_reference(&project, "你们").unwrap();
        assert_eq!(report["words"], 2);
        assert_eq!(report["wer"], 0.5);
        assert_eq!(report["ops"][0]["op"], "same");
        assert_eq!(report["ops"][1]["op"], "substituted");
        assert_eq!(check_reference(&project, "").unwrap()["wer"], 1.0);
        project.lines[0].hidden = true;
        assert_eq!(check_reference(&project, "").unwrap(), json!({"words":0,"wer":0.0,"ops":[]}));
    }

    #[test]
    fn reference_keeps_vietnamese_lexical_acute_despite_russian_settings() {
        let mut project = ListenProject::default();
        project.settings.lang = "ru".into();
        project.made = Some(Made { lang: "vi".into(), ..Default::default() });
        project.lines.push(Line { text: "ban".into(), ..Default::default() });
        let report = check_reference(&project, "ba\u{301}n").unwrap();
        assert_eq!(report["wer"], 1.0);
        assert_eq!(report["words"], 1);
        assert_eq!(report["ops"][0]["expected"], "ba\u{301}n");
    }

    #[test]
    fn two_recognitions_share_the_diarization_gate_but_not_another_backend() {
        const KEY: &str = "test-diar-asr";
        let deadline = Duration::from_secs(5);
        let (ready, waiting) = channel();
        let (entered, active) = channel::<usize>();
        let (other, independent) = channel();
        std::thread::scope(|scope| {
            let mut release = Vec::new();
            let result = diarize_under_gate(KEY, 0, || Ok(()), |_| {
                assert!(acpp::try_one_at_a_time(KEY).is_none());
                Ok(7)
            }, || -> Result<(), String> { panic!("auto loaded WeSpeaker") }, |server, fixed| {
                assert_eq!(*server, 7);
                assert!(fixed.is_none());
                for index in 0..2 {
                    let (resume, paused) = channel();
                    release.push(resume);
                    let ready = ready.clone();
                    let entered = entered.clone();
                    scope.spawn(move || {
                        ready.send(()).unwrap();
                        test_recognition(KEY, None, || {
                            entered.send(index).unwrap();
                            paused.recv_timeout(deadline).unwrap();
                            Ok(())
                        }).unwrap();
                    });
                }
                scope.spawn(|| {
                    test_recognition("test-diar-other", None, || Ok(())).unwrap();
                    other.send(()).unwrap();
                });
                waiting.recv_timeout(deadline).unwrap();
                waiting.recv_timeout(deadline).unwrap();
                independent.recv_timeout(deadline).unwrap();
                assert_eq!(active.recv_timeout(Duration::from_millis(150)), Err(RecvTimeoutError::Timeout));
                Ok("auto")
            }, |server| {
                assert_eq!(*server, 7);
                assert!(acpp::try_one_at_a_time(KEY).is_none());
            });
            assert_eq!(result.unwrap(), "auto");
            let first = active.recv_timeout(deadline).unwrap();
            assert_eq!(active.recv_timeout(Duration::from_millis(150)), Err(RecvTimeoutError::Timeout));
            release[first].send(()).unwrap();
            let second = active.recv_timeout(deadline).unwrap();
            assert_ne!(first, second);
            release[second].send(()).unwrap();
        });
    }

    #[test]
    fn fixed_speakers_release_only_the_selected_server_even_on_failure() {
        const KEY: &str = "test-diar-fixed";
        let paths = ListenPaths {
            repo_root: PathBuf::new(), workspace: PathBuf::new(), models_root: PathBuf::new(), sortformer_onnx: PathBuf::new(),
        };
        assert!(diarize(&paths, Path::new("absent.wav"), &paths.workspace, 1, None).unwrap().is_empty());
        for failure in [None, Some("embedder"), Some("turns")] {
            let mut unloaded = Vec::new();
            let result = diarize_under_gate(KEY, 3, || Ok(()), |_| Ok(42), || {
                if failure == Some("embedder") { Err("embedder".into()) } else { Ok("WeSpeaker") }
            }, |server, fixed| {
                assert!(acpp::try_one_at_a_time(KEY).is_none());
                assert_eq!(*server, 42);
                assert_eq!(fixed, Some((3, "WeSpeaker")));
                if failure == Some("turns") { Err("turns".into()) } else { Ok(()) }
            }, |server| {
                assert!(acpp::try_one_at_a_time(KEY).is_none());
                unloaded.push(*server);
            });
            assert_eq!(result.err().as_deref(), failure);
            assert_eq!(unloaded, [42]);
            assert!(acpp::try_one_at_a_time(KEY).is_some());
        }
    }

    #[test]
    fn cancelling_a_diarization_wait_leaves_the_busy_server_alone() {
        use std::sync::atomic::{AtomicBool, Ordering};
        const KEY: &str = "test-diar-cancel";
        let cancelled = AtomicBool::new(false);
        let deadline = Duration::from_secs(5);
        let (ready, waiting) = channel();
        let (send, result) = channel();
        std::thread::scope(|scope| {
            let held = acpp::one_at_a_time(KEY);
            scope.spawn(|| {
                let check = || {
                    ready.send(()).unwrap();
                    if cancelled.load(Ordering::SeqCst) { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }
                };
                let request = diarize_under_gate::<(), (), ()>(KEY, 0, check,
                    |_| panic!("resolved after cancellation"), || Ok(()),
                    |_, _| panic!("called after cancellation"), |_| panic!("unloaded a busy server"));
                send.send(request).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
            waiting.recv_timeout(deadline).unwrap();
            cancelled.store(true, Ordering::SeqCst);
            let stopped = result.recv_timeout(deadline);
            drop(held);
            assert_eq!(stopped.unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });
        let stopped = diarize_under_gate::<(), (), ()>(KEY, 0, || {
            if acpp::try_one_at_a_time(KEY).is_none() { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }
        }, |_| panic!("resolved after gate cancellation"), || Ok(()),
            |_, _| panic!("called after gate cancellation"), |_| panic!("unloaded without a server"));
        assert_eq!(stopped.unwrap_err(), crate::jobs::CANCELLED);
        assert!(test_recognition(KEY, None, || Ok(())).is_ok());
    }

    #[test]
    fn cancellation_after_resolution_unloads_diarization_before_returning() {
        use std::cell::Cell;

        const KEY: &str = "test-diar-cancel-under-gate";
        for cancel_at in ["resolve", "embedder", "turns", "unload"] {
            let cancelled = Cell::new(false);
            let mut unloaded = Vec::new();
            let result = diarize_under_gate(KEY, 2, || {
                if cancelled.get() { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }
            }, |_| {
                cancelled.set(cancel_at == "resolve");
                Ok(17)
            }, || {
                assert!(!cancelled.get());
                cancelled.set(cancel_at == "embedder");
                Ok(())
            }, |_, fixed| {
                assert!(!cancelled.get());
                assert_eq!(fixed, Some((2, ())));
                cancelled.set(cancel_at == "turns");
                Ok(())
            }, |server| {
                assert!(acpp::try_one_at_a_time(KEY).is_none());
                unloaded.push(*server);
                if cancel_at == "unload" {
                    cancelled.set(true);
                }
            });
            assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
            assert_eq!(unloaded, [17]);
            assert!(acpp::try_one_at_a_time(KEY).is_some());
        }
    }

    #[test]
    fn a_known_text_takes_the_times_of_the_heard_words_sentence_by_sentence() {
        let line = |speaker: &str, words: &[(&str, f64, f64)]| Line {
            start: words[0].1,
            end: words.last().unwrap().2,
            speaker: speaker.into(),
            text: words.iter().map(|w| w.0).collect::<Vec<_>>().join(" "),
            words: words.iter().map(|w| Word { text: w.0.into(), start: w.1, end: w.2, cut: false }).collect(),
            ..Default::default()
        };
        let project = ListenProject {
            duration: 6.0,
            lines: vec![line("0", &[("привет", 0.5, 0.9), ("гит", 1.0, 1.2), ("хаб", 1.2, 1.5)]), line("1", &[("как", 3.0, 3.3), ("дела", 3.4, 3.9)])],
            ..Default::default()
        };
        let lines = align_to_text(&project, "Привет, GitHub! Как дела?");
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].text.as_str(), lines[0].speaker.as_str()), ("Привет, GitHub!", "0"));
        assert_eq!((lines[1].text.as_str(), lines[1].speaker.as_str()), ("Как дела?", "1"));
        assert!((lines[0].start - 0.5).abs() < 1e-6 && (lines[1].words[0].start - 3.0).abs() < 1e-6, "{lines:?}");
    }

    /// A line's text joins its words as the language writes: Chinese without spaces, Russian with them.
    #[test]
    fn a_line_joins_its_words_as_the_language_writes() {
        let words = |ws: &[&str]| ws.iter().map(|w| Word { text: (*w).into(), start: 0.0, end: 0.0, cut: false }).collect::<Vec<_>>();
        assert_eq!(join_words(&words(&["今天", "天", "气", "很好", ","])), "今天天气很好,");
        assert_eq!(join_words(&words(&["Победа", "пришла", "в", "1945", "году", "."])), "Победа пришла в 1945 году.");
    }

    fn word(text: &str, start: f64, end: f64) -> Word {
        Word { text: text.into(), start, end, cut: false }
    }

    #[test]
    fn fixes_replace_one_or_several_words_and_keep_punctuation() {
        let mut words = vec![word("Это", 0.0, 0.3), word("джи", 0.3, 0.5), word("пи", 0.5, 0.7), word("ти,", 0.7, 0.9), word("ага.", 1.0, 1.2)];
        let fixes = [Fix { heard: "джи пи ти".into(), say: "GPT".into() }, Fix { heard: "ага".into(), say: "да".into() }];
        assert_eq!(apply_fixes(&mut words, &fixes), 2);
        assert_eq!(join_words(&words), "Это GPT, да.");
        assert!((words[1].start - 0.3).abs() < 1e-9 && (words[1].end - 0.9).abs() < 1e-9);
    }

    #[test]
    fn fragments_of_one_phrase_merge_but_flagged_lines_stay() {
        let line = |t: &str, s: f64, e: f64, spk: &str| Line { text: t.into(), start: s, end: e, speaker: spk.into(), ..Default::default() };
        let merged = merge_short(vec![line("If", 0.0, 0.3, "0"), line("they find you", 0.32, 1.4, "0"), line("Run!", 1.5, 1.8, "1")]);
        assert_eq!(merged.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), vec!["If they find you", "Run!"]);
        let mut flagged = line("Субтитры сделал DimaTorzok", 2.0, 2.5, "0");
        flagged.flag = Some("credit".into());
        assert_eq!(merge_short(vec![line("Да", 1.5, 1.8, "0"), flagged]).len(), 2);
    }

    #[test]
    fn cut_edges_move_into_the_nearest_quiet_spot() {
        let sr = 16_000u32;
        let mut x = vec![0.5f32; sr as usize * 2];
        for v in &mut x[(0.62 * sr as f64) as usize..(0.66 * sr as f64) as usize] {
            *v = 0.0;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("edges.wav");
        crate::audio::wavio::write_mono_f32(&path, &x, sr).unwrap();
        let (a, b) = snap_cut(&x, sr, 0.76, 1.5);
        assert_eq!(wav_windows::snap_cut(&mut MonoReader::open(&path).unwrap(), 0.76, 1.5).unwrap(), (a, b));
        assert!((a - 0.64).abs() < 0.011, "a word label late by 0.1 s snaps to the middle of the pause: {a}");
        assert!((b - 1.5).abs() < 0.06, "no quiet spot nearby keeps the edge near its label: {b}");
    }

    #[test]
    fn silent_hallucinations_hide_and_voiced_ones_only_get_flagged() {
        let line = |t: &str, s: f64, e: f64| Line { text: t.into(), start: s, end: e, ..Default::default() };
        let mut lines = vec![line("Продолжение следует...", 0.0, 2.0), line("Субтитры сделал DimaTorzok", 5.0, 7.0), line("Привет всем", 8.0, 9.0)];
        let hidden = filter(&mut lines, HallucinationRules::CaseAware, "vocals", &[(0.0, 2.0), (8.0, 9.0)]);
        assert_eq!(hidden, 1);
        assert!(lines[1].hidden && !lines[0].hidden && !lines[2].hidden);
        assert!(lines[1].flag.is_some());
    }
}
