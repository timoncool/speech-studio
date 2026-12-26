//! Работа над голосом, которая идёт задачей очереди: транскрипт рефа (выбранный локальный ASR) и очистка голоса
//! от музыки и шума (Mel-Band Roformer).

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::app::Localize;
use crate::voices::library as lib;

pub struct VoicePaths {
    pub repo_root: PathBuf,
    pub models_root: PathBuf,
    pub voices_dir: PathBuf,
}

pub(super) fn work_dir(voices: &Path, name: &str, what: &str) -> Result<tempfile::TempDir, String> {
    let base = voices.join(".work");
    std::fs::create_dir_all(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    tempfile::Builder::new().prefix(&format!("{what}-")).tempdir_in(&base).map_err(|e| format!("{name}: {e}"))
}

pub(super) fn recognise_reference(p: &VoicePaths, audio: &Path, card_lang: &str, hint: &str, name: &str, progress: &dyn Fn(Value)) -> Result<crate::app::recognition::Heard, String> {
    let lang = reference_language(p, audio, card_lang, hint, progress);
    let engine = match crate::app::recognition::choice_of(&p.repo_root, &p.models_root, &lang, name, "")? {
        crate::engines::models::AsrChoice::CrisperWhisper { .. } => "whisper",
        _ => "",
    };
    crate::app::recognition::ensure(&p.repo_root, &p.models_root, engine, progress)?;
    crate::app::recognition::transcribe(&p.repo_root, &p.models_root, audio, &lang, name)
}

/// The language a reference is recognised in: the one set on its card, or — under «Auto» — the language VoxLingua107
/// hears in it, `hint` (the language of the project the voice speaks in) when the detector holds it likely too: a
/// voice of another language cloned into the project is still recognised in its own. «auto» when it cannot be heard,
/// or when the selected recogniser (CrisperWhisper) reads every language itself and needs no language id.
fn reference_language(p: &VoicePaths, audio: &Path, card_lang: &str, hint: &str, progress: &dyn Fn(Value)) -> String {
    let lang = card_lang.trim();
    if !lang.is_empty() && lang != "auto" {
        return lang.to_string();
    }
    match heard_reference_language(p, audio, hint, progress) {
        Ok(Some(code)) => code,
        Ok(None) => "auto".to_string(),
        Err(e) => {
            tracing::warn!("voice reference language id: {e}");
            "auto".to_string()
        }
    }
}

fn heard_reference_language(p: &VoicePaths, audio: &Path, hint: &str, progress: &dyn Fn(Value)) -> Result<Option<String>, String> {
    let sel = crate::engines::models::load_selection(&p.models_root);
    // CrisperWhisper reads «auto» itself across its languages, so it needs no language id
    let known: &[&str] = match crate::engines::models::resolve_asr_choice(&p.repo_root, &p.models_root, &sel) {
        crate::engines::models::AsrChoice::Ggml { model, .. } | crate::engines::models::AsrChoice::Server { model, .. } => model.languages,
        crate::engines::models::AsrChoice::CrisperWhisper { .. } => return Ok(None),
    };
    crate::app::ensure_components(&p.repo_root, &[crate::engines::models::tcpp_build(&p.models_root).dir(), "langid"], progress)?;
    let work = work_dir(&p.voices_dir, "langid", "langid")?;
    let wav = work.path().join("ref16k.wav");
    crate::audio::media::to_16k_mono(audio, &wav)?;
    crate::app::recognition::spoken_language(&p.models_root, &wav, known, hint)
}

/// Транскрипт рефа тем ASR, что выбран в настройках; пишет `<имя>.txt` и помечает транскрипт как распознанный.
/// `transcribe` for a voice that speaks `lang` (a project's language; empty or «auto» — not known): a voice whose card
/// names no language is recognised in it rather than in the language heard in it.
pub fn transcribe_in(p: &VoicePaths, name: &str, lang: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let source = lib::TranscriptSource::snapshot(&p.voices_dir, name)?;
    transcribe_snapshot(p, name, lang, &source, progress)
}

pub(super) fn transcribe_snapshot(p: &VoicePaths, name: &str, lang: &str, source: &lib::TranscriptSource, progress: &dyn Fn(Value)) -> Result<Value, String> {
    source.validate(&p.voices_dir, name)?;
    let work = work_dir(&p.voices_dir, name, "transcribe")?;
    let input = super::ref_selection::copy_checked(&source.audio, work.path(), &source.hash)?;
    let card = lib::read_card(&p.voices_dir, name)?;
    let shown = if card.display.is_empty() { name.to_string() } else { card.display.clone() };
    progress(json!({ "type": "progress", "stage": "voice_transcript", "msg": t!("voice-transcribing", name = shown) }));
    crate::engines::tts_host::make_room(&p.models_root);
    crate::app::ensure_job_components(&p.repo_root, &p.models_root, false, false, &|ev| progress(ev))?;
    let heard = recognise_reference(p, &input, &source.lang, lang, name, &|ev| progress(ev))?;
    let text = heard.text;
    if text.is_empty() {
        return Err(t!("voice-no-speech", name = name.to_string()));
    }
    source.commit(&p.voices_dir, name, Some(&text), &heard.words)?;
    Ok(json!({ "name": name, "transcript": text }))
}

/// Тайминги слов рефа длиннее `limit`, если их нет: по ним из длинного рефа берётся кусок с его текстом, без них —
/// первые `limit` секунд без текста, а Drama 3 без текста не клонирует. Расшифровку голоса не трогает.
pub fn ensure_words(p: &VoicePaths, name: &str, limit: f64) -> Result<(), String> {
    if lib::read_words(&p.voices_dir, name).is_some() {
        return Ok(());
    }
    let source = lib::TranscriptSource::snapshot(&p.voices_dir, name)?;
    if crate::audio::media::duration(&source.audio)? <= limit + 0.5 {
        return Ok(());
    }
    // Drama 3 can occupy nearly all of a 24 GB card before recognition loads.
    crate::engines::tts_host::unload();
    crate::app::ensure_job_components(&p.repo_root, &p.models_root, false, false, &|_| {})?;
    let work = work_dir(&p.voices_dir, name, "timings")?;
    let input = super::ref_selection::copy_checked(&source.audio, work.path(), &source.hash)?;
    let heard = recognise_reference(p, &input, &source.lang, "", name, &|_| {})?;
    if heard.words.is_empty() {
        return Err(t!("voice-no-speech", name = name.to_string()));
    }
    source.commit(&p.voices_dir, name, None, &heard.words)
}

/// Голос без музыки и шума: Roformer отделяет вокал, он заменяет звук голоса, исходник остаётся в `.originals`.
pub fn clean(p: &VoicePaths, name: &str, expected: &str, progress: &dyn Fn(Value)) -> Result<(Value, String), String> {
    let audio = lib::audio_path(&p.voices_dir, name).ok_or_else(|| t!("voice-missing", name = name.to_string()))?;
    crate::engines::tts_host::make_room(&p.models_root);
    crate::app::ensure_job_components(&p.repo_root, &p.models_root, false, false, &|ev| progress(ev))?;
    crate::app::ensure_components(&p.repo_root, &crate::engines::models::sep_components(&p.models_root)?, &|ev| progress(ev))?;
    let sel = crate::engines::models::load_selection(&p.models_root);
    let cli = crate::engines::models::sep_cli(&p.repo_root, &p.models_root)?;
    let model = crate::engines::models::resolve_sep(&p.models_root, &sel);
    if !cli.is_file() || !model.is_file() {
        return Err(t!("voice-clean-missing"));
    }
    let work = work_dir(&p.voices_dir, name, "clean")?;
    let wav = work.path().join("mix.wav");
    progress(json!({ "type": "progress", "stage": "voice_clean", "msg": t!("voice-cleaning", name = name.to_string()) }));
    // the separator takes 44.1 kHz only and refuses a voice recorded at 48 or 24 kHz
    let input = super::ref_selection::copy_checked(&audio, work.path(), expected)?;
    crate::audio::media::extract_audio(&input, &wav, 44_100, 2)?;
    let stems = work.path().join("stems");
    tracing::info!("separation: {} ({})", cli.display(), crate::engines::models::server_choice(&p.models_root, "sep_backend"));
    let res = dub_sep::separate(&wav, &stems, &cli, &model).map_err(|e| e.localize())?;
    let hash = lib::replace_with_cleaned(&p.voices_dir, name, &res.vocals, expected)?;
    Ok((json!({ "name": name, "cleaned": true }), hash))
}

/// Голос без шума (DPDFNet): `limit_db` — предел подавления, `None` — без предела. Исходник остаётся в `.originals`.
pub fn denoise(p: &VoicePaths, name: &str, expected: &str, limit_db: Option<f32>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let audio = lib::audio_path(&p.voices_dir, name).ok_or_else(|| t!("voice-missing", name = name.to_string()))?;
    crate::app::ensure_components(&p.repo_root, &["dpdfnet"], &|ev| progress(ev))?;
    let work = work_dir(&p.voices_dir, name, "denoise")?;
    let out = work.path().join("denoised.wav");
    let msg = t!("voice-denoising", name = name.to_string());
    let input = super::ref_selection::copy_checked(&audio, work.path(), expected)?;
    crate::engines::denoise::denoise_file(&p.models_root, &input, &out, limit_db, &|f| progress(json!({ "type": "progress", "stage": "voice_clean", "msg": msg, "pct": (f * 100.0) as i64 })))?;
    lib::replace_with_cleaned(&p.voices_dir, name, &out, expected)?;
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
    let quant = crate::engines::models::qwen_quant(&p.models_root);
    let model = if quant == "Q8_0" { "qwen3-tts-design-q8_0" } else { "qwen3-tts-design" };
    // every build brings the codec with it
    let mut parts = vec![model];
    parts.extend(crate::engines::qwen_tts::build_components(&p.models_root)?);
    crate::app::ensure_components(&p.repo_root, &parts, &|ev| progress(ev))?;
    crate::engines::tts_host::make_room(&p.models_root);
    let engine = crate::engines::tts_host::qwen_design(&p.models_root)?;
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
            operation: "voice-design",
            phrase_index: k as usize + 1,
            phrase_count: count.clamp(1, DESIGN_MAX) as usize,
        };
        let s = crate::engines::tts_host::synth(&engine, &req)?;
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
pub fn design_keep(p: &VoicePaths, id: &str, k: u32, name: &str, description: &str, sample: &str, lang: &str) -> Result<String, String> {
    if !id.chars().all(|c| c.is_ascii_hexdigit()) || id.is_empty() {
        return Err(t!("voice-design-gone"));
    }
    let file = design_dir(&p.voices_dir, id).join(format!("{k}.wav"));
    if !file.is_file() {
        return Err(t!("voice-design-gone"));
    }
    let card = lib::VoiceCard { kind: "design".into(), source: description.trim().to_string(), lang: if lang == "auto" { String::new() } else { lang.to_string() }, ..Default::default() };
    let made = lib::import_audio(&p.voices_dir, &lib::sanitize(name), &file, card)?;
    lib::write_transcript(&p.voices_dir, &made, sample.trim())?;
    Ok(made)
}

/// Можно ли чистить голос сейчас: движок и модель Roformer на месте.
pub fn clean_ready(p: &VoicePaths) -> bool {
    let sel = crate::engines::models::load_selection(&p.models_root);
    crate::engines::models::sep_cli(&p.repo_root, &p.models_root).is_ok_and(|cli| cli.is_file())
        && crate::engines::models::resolve_sep(&p.models_root, &sel).is_file()
}

/// Куски рефа по словам распознавания, не длиннее лимита рефа движка (настройка `higgs_ref_secs`, 12 с).
pub fn ref_candidates(p: &VoicePaths, name: &str) -> Result<Value, String> {
    let audio = lib::audio_path(&p.voices_dir, name).ok_or_else(|| t!("voice-missing", name = name.to_string()))?;
    let words = lib::read_words(&p.voices_dir, name).ok_or_else(|| t!("voice-no-words", name = name.to_string()))?;
    let max_len = crate::speech::ref_limit(&p.models_root);
    let work = work_dir(&p.voices_dir, name, "pick")?;
    let wav = work.path().join("ref-16k.wav");
    crate::audio::media::to_16k_mono(&audio, &wav)?;
    let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let found = crate::voices::ref_pick::candidates(&words, &samples, (sr, crate::audio::media::audio_rate(&audio)?), (max_len * 0.4).min(5.0), max_len, 5);
    Ok(json!({ "name": name, "max_len": max_len, "duration": samples.len() as f64 / sr.max(1) as f64, "candidates": found }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The language on a voice's card comes before its project's and before what is heard in it.
    #[test]
    fn a_voice_s_card_language_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let p = VoicePaths { repo_root: dir.path().into(), models_root: dir.path().join("models"), voices_dir: dir.path().join("voices") };
        assert_eq!(reference_language(&p, &dir.path().join("ref.wav"), "en", "ru", &|_| {}), "en");
    }
}
