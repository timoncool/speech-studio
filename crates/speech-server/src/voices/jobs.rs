//! Работа над голосом, которая идёт задачей очереди: транскрипт рефа (выбранный локальный ASR) и очистка голоса
//! от музыки и шума (Mel-Band Roformer).
#[cfg(test)]
mod requirement_tests;
#[cfg(test)]
mod device_tests;

fn prepare_design(
    p: &VoicePaths, ensure: impl FnOnce(&[String]) -> Result<Vec<crate::app::SynthesisPlan>, String>,
) -> Result<crate::app::SynthesisPlan, String> {
    crate::jobs::check_cancelled()?;
    let quant = crate::engines::models::qwen_quant(&p.models_root);
    let keys = [format!("qwen-design:{quant}")];
    let prepared = ensure(&keys)?;
    crate::jobs::check_cancelled()?;
    if crate::engines::models::qwen_quant(&p.models_root) != quant {
        return Err(t!("render-qwen-missing"));
    }
    crate::app::check_requirements(&p.repo_root, &p.models_root, &keys, crate::app::Readiness::Prepared(&prepared))
        .map_err(|(_, e)| e)?;
    prepared.into_iter().find(|plan| plan.key == keys[0]).ok_or_else(|| t!("render-model-changed"))
}


use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::engines::separation_target::Separation;
use crate::voices::library as lib;

#[derive(Clone)]
pub struct VoicePaths {
    pub repo_root: PathBuf,
    pub models_root: PathBuf,
    pub voices_dir: PathBuf,
}

fn work_dir(voices: &Path, name: &str, what: &str) -> Result<tempfile::TempDir, String> {
    let base = voices.join(".work");
    std::fs::create_dir_all(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    tempfile::Builder::new().prefix(&format!("{what}-")).tempdir_in(&base).map_err(|e| format!("{name}: {e}"))
}

fn recognise_reference(p: &VoicePaths, audio: &Path, card_lang: &str, hint: &str, name: &str, progress: &dyn Fn(Value)) -> Result<crate::app::recognition::Heard, String> {
    let selection = || crate::engines::models::try_load_selection(&p.models_root).map_err(|e| e.to_string());
    let selected = selection()?;
    let tiny = crate::app::recognition::tinyasr_requested(&selected, "");
    if !tiny {
        crate::app::ensure_job_components(&p.repo_root, &p.models_root, false, false, progress)?;
    }
    let lang = reference_language(p, audio, card_lang, hint, &selected, progress)?;
    if tiny {
        // Synthesis must use the same installed reference models as the voice editor.
        // A fresh profile prefers TinyASR; it does not require a missing language pack.
        if selection()? != selected { return Err("route_changed".into()); }
        let (heard, _) = crate::app::recognition::transcribe_reference(
            &p.repo_root, &p.models_root, audio, &lang, name, None,
        )?;
        if selection()? != selected { return Err("route_changed".into()); }
        return Ok(heard);
    }
    let choice = crate::app::recognition::choice_of(&p.repo_root, &p.models_root, &lang, name, "")?;
    let engine = match &choice {
        crate::engines::models::AsrChoice::TinyAsr(_) => return Err("route_changed".into()),
        crate::engines::models::AsrChoice::CrisperWhisper { .. } => "whisper",
        crate::engines::models::AsrChoice::Server { .. } => "",
    };
    crate::app::recognition::ensure(&p.repo_root, &p.models_root, engine, progress)?;
    crate::app::recognition::transcribe(&p.repo_root, &p.models_root, audio, &lang, name)
}

/// The language a reference is recognised in: the one set on its card, or — under «Auto» — the language VoxLingua107
/// hears in it, `hint` (the language of the project the voice speaks in) when the detector holds it likely too: a
/// voice of another language cloned into the project is still recognised in its own. «auto» when it cannot be heard,
/// or when the selected recogniser (CrisperWhisper) reads every language itself and needs no language id.
fn reference_language(p: &VoicePaths, audio: &Path, card_lang: &str, hint: &str, sel: &Value, progress: &dyn Fn(Value)) -> Result<String, String> {
    let lang = card_lang.trim();
    if !lang.is_empty() && lang != "auto" {
        return Ok(lang.to_string());
    }
    match heard_reference_language(p, audio, hint, sel, progress)? {
        Some(lang) => Ok(lang),
        None if crate::app::recognition::tinyasr_requested(sel, "") => Err(t!("voice-reference-language-needed")),
        None => Ok("auto".into()),
    }
}

fn heard_reference_language(p: &VoicePaths, audio: &Path, hint: &str, sel: &Value, progress: &dyn Fn(Value)) -> Result<Option<String>, String> {
    // CrisperWhisper reads «auto» itself across its languages, so it needs no language id
    if sel["asr_engine"] == "whisper" {
        return Ok(None);
    }
    let languages;
    let known: &[&str] = if crate::app::recognition::tinyasr_requested(sel, "") {
        // Preserve the reference LID stage, but don't bias it toward Parakeet
        // or the UI locale. choice_of resolves the actual pack after detection.
        languages = crate::app::component_sessions::tinyasr::languages();
        &languages
    } else {
        match crate::engines::models::resolve_asr_choice(&p.repo_root, &p.models_root, sel) {
            crate::engines::models::AsrChoice::Server { model, .. } => model.languages,
            crate::engines::models::AsrChoice::CrisperWhisper { .. } => return Ok(None),
            crate::engines::models::AsrChoice::TinyAsr(_) => return Err("route_changed".into()),
        }
    };
    let binding = || crate::engines::models::stage_binding(&p.models_root, "langid_backend").map_err(|e| e.to_string());
    let selected = binding()?;
    let plan = crate::engines::asr::HelperPlan::new(&p.models_root, "langid", &acpp_server::recognition::LANGID)?;
    let missing = plan.missing()?;
    if !missing.is_empty() {
        if binding()? != selected {
            return Err("route_changed".into());
        }
        let ids = missing.iter().map(String::as_str).collect::<Vec<_>>();
        crate::app::ensure_components(&p.repo_root, &ids, progress)?;
    }
    let work = work_dir(&p.voices_dir, "langid", "langid")?;
    let wav = work.path().join("ref16k.wav");
    crate::audio::media::to_16k_mono(audio, &wav)?;
    if binding()? != selected {
        return Err("route_changed".into());
    }
    let language = crate::app::recognition::spoken_language(&p.models_root, &wav, known, hint)?;
    if binding()? != selected {
        return Err("route_changed".into());
    }
    Ok(language)
}

/// Транскрипт рефа тем ASR, что выбран в настройках; пишет `<имя>.txt` и помечает транскрипт как распознанный.
pub fn transcribe(p: &VoicePaths, name: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    transcribe_in(p, name, "", progress)
}

/// `transcribe` for a voice that speaks `lang` (a project's language; empty or «auto» — not known): a voice whose card
/// names no language is recognised in it rather than in the language heard in it.
pub fn transcribe_in(p: &VoicePaths, name: &str, lang: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    transcribe_expected(p, name, lang, None, progress)
}

pub(super) fn transcribe_expected(
    p: &VoicePaths, name: &str, lang: &str, expected: Option<&str>, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    transcribe_with(&p.voices_dir, name, expected, |source| {
        let shown = if source.card.display.is_empty() { name.to_string() } else { source.card.display.clone() };
        progress(json!({ "type": "progress", "stage": "voice_transcript", "msg": t!("voice-transcribing", name = shown) }));
        crate::engines::tts_host::make_room(&p.models_root);
        recognise_reference(p, &source.audio, &source.card.lang, lang, name, progress)
    })
}

pub(super) type ReferenceAsr = fn(&Path, &Path, &Path, &str, &str, Option<&str>)
    -> Result<(crate::app::recognition::Heard, Value), String>;

pub(super) fn transcribe_card(
    p: &VoicePaths, name: &str, expected: &str, requested: Option<&str>,
    progress: &dyn Fn(Value), recognize: ReferenceAsr,
) -> Result<Value, String> {
    let source = lib::Snapshot::for_edit(&p.voices_dir, name, Some(expected))?;
    crate::jobs::check_cancelled()?;
    progress(json!({"type":"progress","stage":"voice_transcript","msg":t!("voice-transcribing", name = name.to_string())}));
    let lang = crate::app::recognition::reference_language(&source.card.lang);
    let (heard, receipt) = source.process(|source| {
        recognize(&p.repo_root, &p.models_root, &source.audio, &lang, name, requested)
    })?;
    crate::jobs::check_cancelled()?;
    let text = heard.text.trim();
    if text.is_empty() {
        return Err(t!("voice-no-speech", name = name.to_string()));
    }
    // Take the revision from inside the commit, before another job can replace the word timings.
    let saved = publish_transcript(&p.voices_dir, name, source, &heard, crate::jobs::check_cancelled)?;
    Ok(json!({"name":name, "transcript":text, "revision":saved["revision"], "asr":receipt}))
}

pub(super) fn transcribe_with(
    dir: &Path, name: &str, expected: Option<&str>,
    recognise: impl FnOnce(&lib::Snapshot) -> Result<crate::app::recognition::Heard, String>,
) -> Result<Value, String> {
    let source = lib::Snapshot::for_edit(dir, name, expected)?;
    let heard = source.process(recognise)?;
    let text = heard.text.trim();
    if text.is_empty() {
        return Err(t!("voice-no-speech", name = name.to_string()));
    }
    crate::jobs::check_cancelled()?;
    lib::commit_transcript(dir, name, &source.revision, text, Some(&heard.words), true)?;
    Ok(json!({ "name": name, "transcript": text }))
}

fn publish_transcript(
    dir: &Path, name: &str, mut source: lib::Snapshot, heard: &crate::app::recognition::Heard,
    check: impl Fn() -> Result<(), String>,
) -> Result<Value, String> {
    use super::ref_selection::{publish_staged, reference_edit_access, Publication};
    let stage = work_dir(dir, name, "transcript")?;
    source.card.transcript_auto = true;
    lib::write_card(stage.path(), name, &source.card)?;
    let revision = source.revision.clone();
    drop(source);
    lib::write_transcript(stage.path(), name, heard.text.trim())?;
    let timed = !heard.words.is_empty();
    if timed {
        lib::write_words(stage.path(), name, &heard.words)?;
    }
    let _moves = reference_edit_access(dir)?;
    let _guard = lib::lock(dir, name)?;
    publish_staged(dir, stage.path(), name, &revision, Publication::Transcript { timed }, check)
}

/// Тайминги слов рефа длиннее `limit`, если их нет: по ним из длинного рефа берётся кусок с его текстом, без них —
/// первые `limit` секунд без текста, а Drama 3 без текста не клонирует. Расшифровку голоса не трогает.
pub fn ensure_words(p: &VoicePaths, name: &str, limit: f64) -> Result<(), String> {
    let source = {
        let _read = lib::read_lock(&p.voices_dir, name)?;
        let revision = lib::voice_revision(&p.voices_dir, name)?;
        if super::snapshot::words(&p.voices_dir, name)?.is_some() {
            return Ok(());
        }
        lib::Snapshot::capture(&p.voices_dir, name, Some(&revision))?
    };
    let Some(heard) = source.process(|source| {
        if crate::audio::media::duration(&source.audio)? <= limit + 0.5 {
            return Ok(None);
        }
        // распознавание рядом с целой моделью озвучки не входит и в 24 ГБ
        crate::engines::tts_host::unload();
        recognise_reference(p, &source.audio, &source.card.lang, "", name, &|_| {}).map(Some)
    })? else { return Ok(()) };
    if heard.words.is_empty() {
        return Err(t!("voice-no-speech", name = name.to_string()));
    }
    crate::jobs::check_cancelled()?;
    lib::commit_words(&p.voices_dir, name, &source.revision, &heard.words)
}

/// Голос без музыки и шума: Roformer отделяет вокал, он заменяет звук голоса, исходник остаётся в `.originals`.
pub fn clean(p: &VoicePaths, name: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    clean_expected(p, name, None, progress).map(|(result, _)| result)
}

pub(super) fn clean_expected(
    p: &VoicePaths, name: &str, expected: Option<&str>, progress: &dyn Fn(Value),
) -> Result<(Value, String), String> {
    let source = lib::Snapshot::for_edit(&p.voices_dir, name, expected)?;
    let plan = Separation::capture(&p.repo_root, &p.models_root)?;
    let work = work_dir(&p.voices_dir, name, "clean")?;
    let wav = work.path().join("mix.wav");
    progress(json!({ "type": "progress", "stage": "voice_clean", "msg": t!("voice-cleaning", name = name.to_string()) }));
    // the separator takes 44.1 kHz only and refuses a voice recorded at 48 or 24 kHz
    source.process(|source| crate::audio::media::extract_audio(&source.audio, &wav, 44_100, 2))?;
    let clean = work.path().join("vocals.wav");
    plan.run(&p.repo_root, &p.models_root, &wav, progress, |res| {
        std::fs::rename(res.vocals, &clean).map_err(|e| e.to_string())
    })?;
    crate::jobs::check_cancelled()?;
    let saved = source.replace_audio(name, &clean, true, |src, dst| {
        lib::normalize_reference(src, dst)?;
        plan.check(&p.repo_root, &p.models_root)
    }, lib::loudness)?;
    Ok((json!({ "name": name, "cleaned": true }), saved["revision"].as_str().expect("voice revision").into()))
}

/// Голос без шума (DPDFNet): `limit_db` — предел подавления, `None` — без предела. Исходник остаётся в `.originals`.
pub fn denoise(p: &VoicePaths, name: &str, limit_db: Option<f32>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    denoise_expected(p, name, limit_db, None, progress)
}

pub(super) fn denoise_expected(
    p: &VoicePaths, name: &str, limit_db: Option<f32>, expected: Option<&str>, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    let source = lib::Snapshot::for_edit(&p.voices_dir, name, expected)?;
    crate::app::ensure_components(&p.repo_root, &["dpdfnet"], &|ev| progress(ev))?;
    let work = work_dir(&p.voices_dir, name, "denoise")?;
    let out = work.path().join("denoised.wav");
    let msg = t!("voice-denoising", name = name.to_string());
    source.process(|source| {
        crate::engines::denoise::denoise_file(&p.models_root, &source.audio, &out, limit_db, &|f| progress(json!({ "type": "progress", "stage": "voice_clean", "msg": msg, "pct": (f * 100.0) as i64 })))
    })?;
    crate::jobs::check_cancelled()?;
    source.replace_audio(name, &out, true, lib::normalize_reference, lib::loudness)?;
    Ok(json!({ "name": name, "denoised": true }))
}

/// Сколько кандидатов голоса по описанию за раз.
pub const DESIGN_MAX: u32 = 6;

/// Папка пачки кандидатов дизайна голоса.
pub fn design_dir(voices: &Path, id: &str) -> PathBuf {
    voices.join(".design").join(id)
}

/// Кандидаты голоса по описанию (Qwen3-TTS VoiceDesign): образец текста озвучен `count` раз разными сидами в
/// `.design/<ид>/<k>.wav`; ответ — ид пачки и длительность каждого кандидата.
pub fn design(p: &VoicePaths, description: &str, sample: &str, lang: &str, count: u32, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let submitted = crate::app::take_design_submission().ok_or_else(|| t!("render-model-changed"))??;
    let prepared = prepare_design(p, |keys| {
        crate::app::SynthesisPlan::ensure_matching(&p.repo_root, &p.models_root, keys, &submitted, &|ev| progress(ev))
    })?;
    crate::engines::tts_host::make_room(&p.models_root);
    let binding = crate::engines::Binding::new(&p.repo_root, &p.models_root, prepared);
    let engine = binding.acquire(|| crate::engines::tts_host::qwen_design(&p.models_root))?;
    drop_old_designs(&p.voices_dir);
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let dir = design_dir(&p.voices_dir, &id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let lang = if lang == "auto" { "" } else { lang };
    let mut params = crate::engines::tts_host::Params { seed_mode: "random".into(), ..Default::default() };
    params.temperature = 0.9;
    let mut out = Vec::new();
    for k in 0..count.clamp(1, DESIGN_MAX) {
        progress(json!({ "type": "progress", "stage": "voice_design", "msg": t!("voice-designing", n = (k + 1) as i64, total = count as i64), "pct": (k * 100 / count.max(1)) as i64 }));
        let req = crate::engines::tts_host::Request {
            pace: 1.0,
            text: sample,
            lang,
            ref_wav: None,
            ref_text: None,
            preset: None,
            instruct: Some(description),
            params: &params,
            recommended: &params,
            fresh_seed: u64::from_str_radix(&id, 16).unwrap_or(0).wrapping_add(k as u64),
            live: None,
        };
        let s = binding.run(|| crate::engines::tts_host::synth(&engine, &req))?;
        let file = dir.join(format!("{k}.wav"));
        crate::audio::wavio::write_mono_f32(&file, &s.samples, s.sr as u32)?;
        out.push(json!({ "k": k, "seconds": s.samples.len() as f64 / s.sr.max(1) as f64, "seed": s.seed }));
    }
    Ok(json!({ "id": id, "candidates": out }))
}

/// Кандидаты прошлых дизайнов старше суток: их уже не сохраняют, а место они занимают в папке голосов.
fn drop_old_designs(voices: &Path) {
    let Ok(rd) = std::fs::read_dir(voices.join(".design")) else { return };
    for e in rd.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 24 * 3600);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Кандидат дизайна — голос библиотеки: звук с громкостью рефа, текст образца — его транскрипт, описание — источник.
pub fn design_keep(p: &VoicePaths, id: &str, k: u32, name: &str, description: &str, sample: &str, lang: &str) -> Result<Value, String> {
    if !id.chars().all(|c| c.is_ascii_hexdigit()) || id.is_empty() {
        return Err(t!("voice-design-gone"));
    }
    let file = design_dir(&p.voices_dir, id).join(format!("{k}.wav"));
    if !file.is_file() {
        return Err(t!("voice-design-gone"));
    }
    let card = lib::VoiceCard { kind: "design".into(), source: description.trim().to_string(), lang: if lang == "auto" { String::new() } else { lang.to_string() }, ..Default::default() };
    lib::import_reference(&p.voices_dir, &lib::sanitize(name), &file, card, sample)
}

/// Можно ли чистить голос сейчас: движок и модель Roformer на месте.
pub fn clean_ready(p: &VoicePaths) -> bool {
    Separation::capture(&p.repo_root, &p.models_root).is_ok()
}

/// Куски рефа по словам распознавания, не длиннее лимита рефа движка (настройка `higgs_ref_secs`, 12 с).
pub fn ref_candidates(p: &VoicePaths, name: &str) -> Result<Value, String> {
    let source = super::snapshot::capture(p, name, "current")?;
    let words = source.words.as_ref()
        .ok_or_else(|| t!("voice-no-words", name = name.to_string()))?;
    let sel = crate::engines::models::load_selection(&p.models_root);
    let max_len = sel.get("higgs_ref_secs").and_then(Value::as_str).and_then(|v| v.parse::<f64>().ok()).unwrap_or(12.0);
    let work = work_dir(&p.voices_dir, name, "pick")?;
    let wav = work.path().join("ref-16k.wav");
    let audio = source.freeze_audio()?;
    crate::audio::media::to_16k_mono(&audio.path, &wav)?;
    let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let found = crate::voices::ref_pick::candidates(words, &samples, sr, (max_len * 0.4).min(5.0), max_len, 5);
    audio.verify()?;
    if !super::snapshot::same_snapshot(p, &source)? {
        return Err(lib::CHANGED.into());
    }
    Ok(json!({ "name": name, "max_len": max_len, "duration": samples.len() as f64 / sr.max(1) as f64, "candidates": found }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard() -> crate::app::recognition::Heard {
        crate::app::recognition::Heard {
            text: "heard".into(),
            words: vec![crate::voices::ref_pick::Word { word: "heard".into(), start: 0.0, end: 0.1 }],
        }
    }

    #[test]
    fn explicit_card_job_pins_the_source_and_writes_only_a_successful_answer() {
        let (tmp, p) = super::super::ref_selection::tests::fixture();
        let dir = tmp.path();
        let before = lib::voice_revision(dir, "A").unwrap();
        lib::patch_card(dir, "A", &before, &json!({"lang":"ru"})).unwrap();
        assert_eq!(transcribe_card(&p, "A", &before, None, &|_| {}, |_,_,_,_,_,_| unreachable!()).unwrap_err(), lib::CHANGED);
        let expected = lib::voice_revision(dir, "A").unwrap();
        for (request, error) in [(Some("nemotron"), "missing"), (None, crate::jobs::CANCELLED)] {
            let failure = transcribe_card(&p, "A", &expected, request, &|_| {}, |_,_,_,lang,_,requested| {
                assert_eq!(lang, "ru");
                Err(if requested.is_some() { "missing" } else { crate::jobs::CANCELLED }.into())
            });
            assert_eq!(failure.unwrap_err(), error);
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), expected);
        }
        let failed = transcribe_card(&p, "A", &expected, None, &|_| {}, |_,_,_,_,_,_| {
            Ok((crate::app::recognition::Heard { text: " ".into(), words: vec![] }, json!({})))
        });
        assert!(failed.is_err());
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), expected);
        let error = transcribe_card(&p, "A", &expected, None, &|_| {}, |repo,_,audio,_,name,_| {
            assert!(audio.starts_with(repo.join(".work")));
            lib::commit_transcript(repo, name, &lib::voice_revision(repo, name)?, "mine", None, false)?;
            Ok((heard(), json!({})))
        }).unwrap_err();
        assert_eq!(error, lib::CHANGED);
        assert_eq!(lib::read_transcript(dir,"A").as_deref(), Some("mine"));
        assert!(!lib::read_card(dir, "A").unwrap().transcript_auto);
    }

    #[tokio::test]
    async fn cancellation_during_recognition_discards_even_a_successful_answer() {
        use crate::jobs::{JobKind, JobMeta, JobQueue};
        let (tmp, p) = super::super::ref_selection::tests::fixture();
        let before = lib::voice_revision(tmp.path(), "A").unwrap();
        let expected = before.clone();
        let queue = JobQueue::new();
        let (started, wait) = tokio::sync::oneshot::channel();
        let (resume, gate) = std::sync::mpsc::channel();
        let id = queue.enqueue(JobMeta::new(JobKind::VoiceTranscript, Some("voice:A")), Box::new(move |_| {
            let started = std::cell::RefCell::new(Some(started));
            transcribe_card(&p, "A", &expected, None, &|_| {
                started.borrow_mut().take().unwrap().send(()).unwrap();
                gate.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            }, |_,_,_,_,_,_| Ok((heard(), json!({"id":"nemotron"}))))
        })).await.unwrap();
        wait.await.unwrap();
        queue.cancel(&id).await.unwrap();
        resume.send(()).unwrap();
        assert_eq!(queue.wait(&id, 5).await.unwrap()["status"], "cancelled");
        assert_eq!(lib::voice_revision(tmp.path(),"A").unwrap(), before);
    }

    #[test]
    fn background_transcription_keeps_the_text_only_contract_and_releases_its_snapshot() {
        let (tmp, _) = super::super::ref_selection::tests::fixture();
        let dir = tmp.path();
        let revision = lib::voice_revision(dir, "A").unwrap();
        let original = lib::audio_revision(&dir.join("A.wav")).unwrap();
        let mut frozen = PathBuf::new();
        let result = transcribe_with(dir, "A", Some(&revision), |source| {
            frozen = source.audio.clone();
            assert!(frozen.starts_with(dir.join(lib::WORK)));
            assert_eq!(lib::audio_revision(&frozen)?, original);
            Ok(heard())
        }).unwrap();
        assert_eq!(result, json!({"name":"A","transcript":"heard"}));
        assert!(!frozen.exists());
        assert_eq!(lib::audio_revision(&dir.join("A.wav")).unwrap(), original);
        assert_eq!(lib::read_words(dir, "A").unwrap(), heard().words);
        assert!(!dir.join(".originals").exists());
    }

    #[test]
    fn recognition_cannot_publish_text_for_a_rewritten_private_wav() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        crate::audio::wavio::write_mono_f32(&dir.join("A.wav"), &[0.1; 1600], 16000).unwrap();
        let before = lib::voice_revision(dir, "A").unwrap();
        let mut replaced = false;
        let result = transcribe_with(dir, "A", Some(&before), |source| {
            let mut bytes = std::fs::read(&source.audio).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            match std::fs::write(&source.audio, bytes) {
                Ok(()) => replaced = true,
                #[cfg(windows)]
                Err(e) => assert!(matches!(e.raw_os_error(), Some(5 | 32)), "{e}"),
                #[cfg(not(windows))]
                Err(e) => panic!("{e}"),
            }
            Ok(heard())
        });
        if replaced {
            assert_eq!(result.unwrap_err(), lib::CHANGED);
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
        } else {
            assert_eq!(result.unwrap()["transcript"], "heard");
        }
    }

    #[test]
    fn ensure_words_rejects_a_half_published_or_unreadable_alignment_before_asr() {
        let (tmp, p) = super::super::ref_selection::tests::fixture();
        let dir = tmp.path();
        let guard = lib::lock(dir, "A").unwrap();
        assert_eq!(ensure_words(&p, "A", 0.1).unwrap_err(), lib::CHANGED);
        drop(guard);
        std::fs::write(dir.join("A.words.json"), b"[").unwrap();
        let before = lib::voice_revision(dir, "A").unwrap();
        assert!(ensure_words(&p, "A", 0.1).unwrap_err().contains("A.words.json"));
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
    }

    #[test]
    fn cancellation_at_publication_preserves_the_entire_transcript_bundle() {
        for after_moves in [false, true] {
            let (tmp, _) = super::super::ref_selection::tests::fixture();
            let dir = tmp.path();
            std::fs::rename(dir.join("A.txt"), dir.join("A.wav.txt")).unwrap();
            let before = lib::voice_revision(dir, "A").unwrap();
            let source = lib::Snapshot::capture(dir, "A", Some(&before)).unwrap();
            let checked = std::cell::Cell::new(false);
            let error = publish_transcript(dir, "A", source, &heard(), || {
                assert!(lib::lock(dir, "A").is_err());
                let moved = checked.replace(true);
                assert_eq!(dir.join("A.txt").exists(), moved);
                if moved == after_moves { Err(crate::jobs::CANCELLED.into()) } else { Ok(()) }
            }).unwrap_err();
            assert_eq!(error, crate::jobs::CANCELLED);
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
            assert!(dir.join("A.wav.txt").is_file());
            assert!(!dir.join(".originals").exists());
        }
    }

    #[test]
    fn untimed_transcript_replaces_pack_text_and_removes_old_timings() {
        let (tmp, p) = super::super::ref_selection::tests::fixture();
        let dir = tmp.path();
        std::fs::rename(dir.join("A.txt"), dir.join("A.lab")).unwrap();
        let before = lib::voice_revision(dir, "A").unwrap();
        let audio = lib::audio_revision(&dir.join("A.wav")).unwrap();
        let saved = transcribe_card(&p, "A", &before, None, &|_| {}, |_,_,_,_,_,_| {
            Ok((crate::app::recognition::Heard { text: " heard ".into(), words: vec![] }, json!({"id":"nemotron"})))
        }).unwrap();
        assert_eq!(saved["revision"], lib::voice_revision(dir, "A").unwrap());
        assert_eq!(lib::read_transcript(dir, "A").as_deref(), Some("heard"));
        assert!(lib::read_card(dir, "A").unwrap().transcript_auto);
        assert!(!dir.join("A.lab").exists());
        assert!(dir.join("A.txt").is_file());
        assert!(!dir.join("A.words.json").exists());
        assert_eq!(lib::audio_revision(&dir.join("A.wav")).unwrap(), audio);
    }

    #[test]
    fn recognition_uses_a_frozen_recording_and_rejects_edits_before_and_during_work() {
        for edit in ["text", "delete", "favorite", "audio"] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let audio = dir.join("A.wav");
            crate::audio::wavio::write_mono_f32(&audio, &[0.1; 1600], 16000).unwrap();
            transcribe_with(dir, "A", None, |_| Ok(heard())).unwrap();
            let queued = lib::voice_revision(dir, "A").unwrap();
            let mut saved = String::new();
            let error = transcribe_with(dir, "A", Some(&queued), |source| {
                assert!(source.audio.starts_with(dir.join(".work")));
                let before = std::fs::read(&source.audio).unwrap();
                match edit {
                    "text" => lib::commit_transcript(dir, "A", &queued, "mine", None, false)?,
                    "delete" => lib::commit_transcript(dir, "A", &queued, "", None, false)?,
                    "favorite" => { lib::patch_card(dir, "A", &queued, &json!({"favorite": true}))?; }
                    _ => {
                        crate::audio::wavio::write_mono_f32(&audio, &[0.2; 1600], 16000)?;
                        assert_eq!(std::fs::metadata(&audio).unwrap().len(), before.len() as u64);
                        assert_eq!(std::fs::read(&source.audio).unwrap(), before);
                    }
                }
                saved = lib::voice_revision(dir, "A")?;
                Ok(heard())
            }).unwrap_err();
            assert_eq!(error, lib::CHANGED);
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), saved);
            assert_eq!(transcribe_with(dir, "A", Some(&queued), |_| panic!("stale queue entry")).unwrap_err(), lib::CHANGED);
            assert_eq!(lib::commit_words(dir, "A", &queued, &heard().words).unwrap_err(), lib::CHANGED);
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), saved);
            match edit {
                "text" => {
                    lib::commit_words(dir, "A", &saved, &heard().words).unwrap();
                    assert_eq!(lib::read_transcript(dir, "A").as_deref(), Some("mine"));
                    assert!(!lib::read_card(dir, "A").unwrap().transcript_auto);
                }
                "delete" => assert!(lib::read_transcript(dir, "A").is_none() && lib::read_words(dir, "A").is_none()),
                "favorite" => assert!(lib::read_card(dir, "A").unwrap().favorite),
                _ => assert_ne!(queued, saved),
            }
        }
    }

    #[test]
    fn a_late_transcription_cannot_overwrite_the_cleaned_version() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        crate::audio::wavio::write_mono_f32(&dir.join("A.wav"), &[0.1; 1600], 16000).unwrap();
        let error = transcribe_with(dir, "A", None, |source| {
            let clean = lib::Snapshot::capture(dir, "A", Some(&source.revision))?;
            clean.replace_audio("A", &source.audio, true, |_, dst| {
                crate::audio::wavio::write_mono_f32(dst, &[0.3; 1600], 16000)
            }, |_| unreachable!())?;
            Ok(heard())
        }).unwrap_err();
        assert_eq!(error, lib::CHANGED);
        assert!(lib::read_card(dir, "A").unwrap().cleaned);
        assert!(lib::read_transcript(dir, "A").is_none() && lib::read_words(dir, "A").is_none());
    }

    #[test]
    fn eng_remove_eng_stream_range_invalid_langid_never_requests_a_download() {
        let dir = tempfile::tempdir().unwrap();
        let p = VoicePaths { repo_root: dir.path().into(), models_root: dir.path().join("models"), voices_dir: dir.path().join("voices") };
        std::fs::create_dir(&p.models_root).unwrap();
        std::fs::write(p.models_root.join("active.json"), r#"{"asr_engine":"nemotron","langid_backend":"invalid"}"#).unwrap();
        let sel = crate::engines::models::try_load_selection(&p.models_root).unwrap();
        let error = reference_language(&p, &dir.path().join("ref.wav"), "auto", "", &sel, &|_| panic!("unexpected download")).unwrap_err();
        assert_eq!(error, "invalid_backend");
        assert!(!p.voices_dir.exists());
    }

    /// The language on a voice's card comes before its project's and before what is heard in it.
    #[test]
    fn a_voice_s_card_language_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let p = VoicePaths { repo_root: dir.path().into(), models_root: dir.path().join("models"), voices_dir: dir.path().join("voices") };
        assert_eq!(reference_language(&p, &dir.path().join("ref.wav"), "en", "ru", &json!({}), &|_| {}).unwrap(), "en");
    }

    #[test]
    fn synth_reference_on_fresh_profile_does_not_pin_a_missing_russian_pack() {
        let dir = tempfile::tempdir().unwrap();
        let p = VoicePaths { repo_root: dir.path().into(), models_root: dir.path().join("models"), voices_dir: dir.path().join("voices") };
        std::fs::create_dir(&p.models_root).unwrap();
        let active = p.models_root.join("active.json");
        let recognize = || recognise_reference(&p, &dir.path().join("unused.wav"), "ru", "ru", "A",
            &|_| panic!("no implicit downloads")).err().unwrap();
        if crate::app::component_sessions::tinyasr::supported_host() {
            std::fs::write(&active, r#"{"asr_backend":"cpu","tinyasr_pack":"auto"}"#).unwrap();
            assert_eq!(recognize(), t!("voice-reference-asr-missing", name = "A".to_string(), lang = "ru".to_string()));
            std::fs::write(&active, r#"{"asr_backend":"cpu","tinyasr_pack":"tinyasr-en-ru-uk"}"#).unwrap();
            assert_eq!(recognize(), t!("voice-reference-asr-override", engine = "tinyasr".to_string(), lang = "ru".to_string()));
        }
    }

    #[test]
    fn tinyasr_reference_uses_lid_only_for_auto_and_never_prepares_a_gpu_for_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = VoicePaths { repo_root: dir.path().into(), models_root: dir.path().join("models"), voices_dir: dir.path().join("voices") };
        std::fs::create_dir(&p.models_root).unwrap();
        let sel = json!({"asr_engine":"tinyasr","langid_backend":"invalid","sep_backend":"gpu"});
        let active = p.models_root.join("active.json");
        std::fs::write(&active, sel.to_string()).unwrap();
        let audio = dir.path().join("ref.wav");
        let no_download = |_: Value| -> () { panic!("unexpected download") };
        assert_eq!(reference_language(&p, &audio, "fr", "ru", &sel, &no_download).unwrap(), "fr");
        assert_eq!(reference_language(&p, &audio, "auto", "ru", &sel, &no_download).unwrap_err(), "invalid_backend");
        // No pack in this isolated repository: fail before opening the audio.
        assert!(recognise_reference(&p, &audio, "fr", "ru", "A", &no_download).is_err());
        assert_eq!(crate::engines::models::try_load_selection(&p.models_root).unwrap(), sel);
    }
}
