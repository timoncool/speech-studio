//! Задачи Speech: синтез блоков и экспорт. Синтез перечитывает проект перед каждым блоком и пишет дубль сразу —
//! правки окна и агента во время озвучки не теряются, а окно видит блоки готовыми по одному. Сырой выход модели —
//! FLAC в `takes/`. Экспорт склеивает выбранные дубли с паузами (отрицательная — перекрытие), ставит громкость
//! пресета в два прохода и кодирует в нужный формат; блоки без звука или устаревшие экспорт не пропускает.

use super::naming::{name_keys, sequence_width, EXPORT_NAME_KEYS};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::speech::{project as sp, text as stx};
use crate::speech::project::{Block, SpeechProject, Take};
use crate::speech::text::Piece;
use crate::engines::tts_host;
use super::preparation::{self, opts as prep_opts};

pub const SR: u32 = 24_000;

#[derive(Clone)]
pub struct SpeechPaths {
    pub repo_root: PathBuf,
    pub workspace: PathBuf,
    pub voices_dir: PathBuf,
    pub models_root: PathBuf,
}

/// Loads what voicing `engine` with `voice` in `lang` takes before its first phrase: the engine as that phrase will
/// use it (a clone or the engine's own voice) and, for Russian, the stress model.
/// A phrase said aloud goes into the timings: its engine and voice, the wait the person heard, the engine's time.
fn time_aloud(live: &crate::speech::live::Phrase, take: &Take) {
    if live.is_aloud() {
        crate::app::note("tts", json!({
            "block": live.block(), "engine": take.engine, "voice": take.voice, "chars": take.text.chars().count(),
            "heard_ms": take.heard_ms, "first_ms": take.first_ms, "synth_ms": (take.synth_secs * 1000.0).round() as u64,
            "audio_secs": (take.duration * 100.0).round() / 100.0, "queue_wait_ms": crate::speech::live::queue_wait_ms(live.block()),
        }));
    }
}

/// Loads `engine` (and the stress model for Russian) ahead of its first phrase; how long it took goes into the timings.
pub fn warm(p: &SpeechPaths, engine: &str, voice: Option<&str>, lang: &str) -> Result<(), String> {
    let started = std::time::Instant::now();
    let warmed = load(p, engine, voice, lang);
    crate::app::note("load", json!({ "engine": engine, "voice": voice, "ms": started.elapsed().as_millis() as u64, "error": warmed.as_ref().err() }));
    warmed
}

fn load(p: &SpeechPaths, engine: &str, voice: Option<&str>, lang: &str) -> Result<(), String> {
    let clones = voice.is_some_and(|v| crate::voices::audio_path(&p.voices_dir, v).is_some());
    if engine == crate::engines::models::DRAMA_TTS {
        tts_host::drama(&p.models_root)?;
    } else if engine == crate::engines::supertonic::ENGINE {
        tts_host::supertonic(&p.repo_root, &p.models_root)?;
    } else if crate::engines::qwen_tts::is_engine(engine) {
        tts_host::qwen(&p.models_root, clones, engine == crate::engines::qwen_tts::ENGINE_STRESS)?;
    } else if engine == crate::engines::audio8::ENGINE {
        tts_host::audio8(&p.repo_root, &p.models_root)?;
    } else if engine == "higgs" {
        tts_host::higgs(&p.repo_root, &p.models_root)?;
    }
    if matches!(lang, "ru" | "auto" | "") && crate::engines::stress::installed(&p.repo_root) {
        crate::engines::stress::shared(&p.models_root)?;
    }
    Ok(())
}

/// The Higgs quantization the settings pick.
pub fn higgs_quant(p: &SpeechPaths) -> String {
    crate::engines::models::resolve_tts(&p.models_root, &crate::engines::models::load_selection(&p.models_root)).1
}

pub fn ref_limit(models_root: &Path) -> f64 {
    crate::engines::models::load_selection(models_root).get("higgs_ref_secs").and_then(Value::as_str).and_then(|v| v.parse::<f64>().ok()).unwrap_or(12.0)
}

/// The voice, when it is one of the engine's own voices rather than a library voice.
fn preset_of<'a>(engine: &str, voice: Option<&'a str>) -> Option<&'a str> {
    let voice = voice?;
    crate::engines::get(engine).filter(|e| e.presets.iter().any(|p| p.id == voice)).map(|_| voice)
}

/// Ключи синтеза всех блоков проекта при нынешних голосах и настройках.
pub fn keys(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
    let limit = ref_limit(&p.models_root);
    let entries = dictionary(p, project);
    let mut tags: BTreeMap<(String, Option<String>), String> = BTreeMap::new();
    let mut engines: BTreeMap<String, String> = BTreeMap::new();
    project
        .blocks()
        .map(|b| {
            let voice = project.voice_of(b);
            let own = project.engine_of(b);
            let engine = engines.entry(own.to_string()).or_insert_with(|| engine_tag(p, project, own)).clone();
            let tag = tags
                .entry((own.to_string(), voice.clone()))
                .or_insert_with(|| match preset_of(own, voice.as_deref()) {
                    Some(preset) => format!("preset:{preset}"),
                    None => crate::speech::voice_tag(&p.voices_dir, voice.as_deref()),
                })
                .clone();
            let prep = preparation::fingerprint(&b.text, &prep_opts(p, project, project.lang_of(b), own, voice.as_deref(), &entries, sp::stress_applies(project, b, &b.text)));
            // движок дообрабатывает фразу адаптером после подготовки: ревизия адаптера тоже меняет звук
            let adapter = adapter_revision(own);
            let prep = if adapter.is_empty() { prep } else { format!("{prep}|{adapter}") };
            (b.id.clone(), sp::synth_key(project, b, &tag, &engine, limit, &prep))
        })
        .collect()
}

/// The synthesis key this block would have if its text were `text`, everything else of the project kept as it is. A
/// fragment or an imported recording is written keyed for the corrected text before the block holds that text, so a
/// failed write cannot leave a corrected script beside a take of the old one.
pub(crate) fn key_for_text(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str) -> String {
    let mut probe = b.clone();
    probe.text = text.to_string();
    let limit = ref_limit(&p.models_root);
    let entries = dictionary(p, project);
    let voice = project.voice_of(&probe);
    let own = project.engine_of(&probe);
    let engine = engine_tag(p, project, own);
    let tag = match preset_of(own, voice.as_deref()) {
        Some(preset) => format!("preset:{preset}"),
        None => crate::speech::voice_tag(&p.voices_dir, voice.as_deref()),
    };
    let prep = preparation::fingerprint(&probe.text, &prep_opts(p, project, project.lang_of(&probe), own, voice.as_deref(), &entries, sp::stress_applies(project, &probe, &probe.text)));
    let adapter = adapter_revision(own);
    let prep = if adapter.is_empty() { prep } else { format!("{prep}|{adapter}") };
    sp::synth_key(project, &probe, &tag, &engine, limit, &prep)
}

/// Ревизия того, что движок делает с фразой после подготовки: адаптер снимает разметку, которой движок не понимает.
/// Он меняет звучание, не меняя отпечатка подготовки, поэтому ревизия входит в ключ синтеза и отменяет дубли,
/// озвученные по прежним правилам; у движков, чей адаптер не менялся, она пуста — их ключи остаются прежними.
fn adapter_revision(engine: &str) -> &'static str {
    match engine {
        // Drama 3: ремарка в скобках — указание, а не речь; до этой ревизии она читалась как слова.
        crate::engines::models::DRAMA_TTS => "drama3-remark-v1",
        _ => "",
    }
}

struct KeyCache {
    settings: String,
    entries: String,
    blocks: std::collections::HashMap<String, (String, String)>,
}

/// How many projects keep their keys: the window walks a handful of books in a row.
const KEYS_CACHE_PROJECTS: usize = 4;

fn keys_cache() -> &'static std::sync::Mutex<Vec<(String, KeyCache)>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<(String, KeyCache)>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Keeps the answer just read and forgets the one read longest ago. The newest answer must stay: a fifth project that
/// pushed itself out at once would walk all its blocks on every read again.
fn remember_keys(cache: &mut Vec<(String, KeyCache)>, id: String, entry: KeyCache) {
    cache.push((id, entry));
    while cache.len() > KEYS_CACHE_PROJECTS {
        cache.remove(0);
    }
}

/// Keys for the reads of the window: a book of thousands of blocks changes a phrase at a time, so the keys of blocks whose
/// sound inputs did not change come from the last answer (a full walk is about a third of a second on 4500 blocks). A
/// change of the settings, the model choice or the dictionary changes the inputs; a project that continues each block
/// from the previous take keeps no cache.
pub fn keys_cached(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
    if project.settings.continuation {
        return keys(p, project);
    }
    let limit = ref_limit(&p.models_root);
    let entries = dictionary(p, project);
    let selection = serde_json::to_string(&crate::engines::models::load_selection(&p.models_root)).unwrap_or_default();
    // RUAccent picks tiny2 or big_poetry by what is installed, not by active.json: that choice is in the preparation
    // fingerprint of a Russian block, so a download or a removal has to invalidate the cached keys too.
    let stress_model = crate::engines::stress::omograph_model(&p.models_root);
    let settings_sig = format!("{selection}\u{1f}{stress_model}\u{1f}{}", serde_json::to_string(&project.settings).unwrap_or_default());
    let entries_sig = serde_json::to_string(&entries).unwrap_or_default();
    let id = format!("{}|{}|{}|{}", p.workspace.display(), project.kind, project.created, project.name);
    let mut cache = keys_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let known = cache
        .iter()
        .position(|(key, _)| *key == id)
        .map(|at| cache.remove(at))
        .filter(|(_, entry)| entry.settings == settings_sig && entry.entries == entries_sig)
        .map(|(_, entry)| entry.blocks)
        .unwrap_or_default();
    let mut tags: BTreeMap<(String, Option<String>), String> = BTreeMap::new();
    let mut engines: BTreeMap<String, String> = BTreeMap::new();
    let mut out = BTreeMap::new();
    let mut stored = std::collections::HashMap::with_capacity(project.blocks().count());
    for b in project.blocks() {
        let voice = project.voice_of(b);
        let own = project.engine_of(b);
        let engine = engines.entry(own.to_string()).or_insert_with(|| engine_tag(p, project, own)).clone();
        let tag = tags
            .entry((own.to_string(), voice.clone()))
            .or_insert_with(|| match preset_of(own, voice.as_deref()) {
                Some(preset) => format!("preset:{preset}"),
                None => crate::speech::voice_tag(&p.voices_dir, voice.as_deref()),
            })
            .clone();
        // The key without what preparation adds: cheap, and it says whether the block's sound inputs changed at all.
        // The raw text joins it: preparation matches the dictionary rules against the untrimmed text, so a leading space
        // can change what is spoken while the trimmed text the key hashes stays the same.
        let inputs = format!("{}\u{1f}{}", sp::synth_key(project, b, &tag, &engine, limit, ""), b.text);
        let key = match known.get(&b.id) {
            Some((before, key)) if *before == inputs => key.clone(),
            _ => {
                let prep = preparation::fingerprint(&b.text, &prep_opts(p, project, project.lang_of(b), own, voice.as_deref(), &entries, sp::stress_applies(project, b, &b.text)));
                // движок дообрабатывает фразу адаптером после подготовки: ревизия адаптера тоже меняет звук
                let adapter = adapter_revision(own);
                let prep = if adapter.is_empty() { prep } else { format!("{prep}|{adapter}") };
                sp::synth_key(project, b, &tag, &engine, limit, &prep)
            }
        };
        stored.insert(b.id.clone(), (inputs, key.clone()));
        out.insert(b.id.clone(), key);
    }
    remember_keys(&mut cache, id, KeyCache { settings: settings_sig, entries: entries_sig, blocks: stored });
    out
}

/// Renames a library voice (`rename` moves its files) and the Speech projects that speak with it follow: they name
/// the new voice, and a take made with the old name stays the block's voiced take, the voice being the same sound.
pub fn rename_voice(p: &SpeechPaths, from: &str, to: &str, rename: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let mut using: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    for entry in std::fs::read_dir(&p.workspace).into_iter().flatten().flatten() {
        let pid = entry.file_name().to_string_lossy().into_owned();
        if !crate::speech::project_path(&p.workspace, &pid).is_file() {
            continue;
        }
        let Ok(project) = crate::speech::load(&p.workspace, &pid) else { continue };
        if project.clone().rename_voice(from, to) {
            using.push((pid, keys(p, &project)));
        }
    }
    rename()?;
    for (pid, before) in using {
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.rename_voice(from, to);
            let after = keys(p, project);
            for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
                if let (Some(old), Some(new)) = (before.get(&b.id), after.get(&b.id)) {
                    b.takes.iter_mut().filter(|t| &t.key == old).for_each(|t| t.key = new.clone());
                }
            }
        })?;
    }
    Ok(())
}

/// Что за движок и модель озвучивают блок — часть ключа дубля.
pub(crate) fn engine_tag(p: &SpeechPaths, project: &SpeechProject, engine: &str) -> String {
    if engine == "openrouter" {
        let (m, v) = crate::app::voice_synthesis::model_and_voice(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice).unwrap_or_default();
        format!("openrouter:{m}:{v}")
    } else if engine == "google" {
        let g = crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice);
        g.map(|g| format!("google:{}:{}", g.model, g.voice)).unwrap_or_else(|_| "google".into())
    } else if matches!(engine, "fal" | "runware") {
        let values = serde_json::to_string(&project.settings.cloud_values).unwrap_or_default();
        format!("{}:{}:{}", engine, project.settings.cloud_model, &blake3::hash(values.as_bytes()).to_hex()[..10])
    } else if engine == crate::engines::models::DRAMA_TTS {
        crate::engines::models::DRAMA_TTS.to_string()
    } else if engine == crate::engines::supertonic::ENGINE {
        format!("{}:int8", crate::engines::supertonic::ENGINE)
    } else if engine == crate::engines::audio8::ENGINE {
        format!("{}:q8_0", crate::engines::audio8::ENGINE)
    } else if crate::engines::qwen_tts::is_engine(&engine) {
        format!("{}:{}", engine, crate::engines::models::qwen_quant(&p.models_root))
    } else {
        format!("higgs:{}", higgs_quant(p))
    }
}

/// Записи словаря для проекта сверху вниз: его собственные, затем глобальные.
pub fn dictionary(p: &SpeechPaths, project: &SpeechProject) -> Vec<crate::text::pron_dict::Entry> {
    let mut all = project.dictionary.clone();
    all.extend(crate::text::pron_dict::load_global(&p.repo_root));
    all
}

pub(crate) fn takes_dir(p: &SpeechPaths, pid: &str) -> PathBuf {
    p.workspace.join(pid).join("takes")
}

fn seed_for(block: &str, n: u32) -> u64 {
    let h = blake3::hash(format!("{block}|{n}|{}", sp::now()).as_bytes());
    u64::from_le_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

fn resample_to(samples: Vec<f32>, sr: i32) -> Vec<f32> {
    if sr as u32 == SR || sr <= 0 {
        return samples;
    }
    let ratio = SR as f64 / sr as f64;
    let n = (samples.len() as f64 * ratio) as usize;
    (0..n)
        .map(|i| {
            let x = i as f64 / ratio;
            let a = x.floor() as usize;
            let f = (x - a as f64) as f32;
            let s0 = samples.get(a).copied().unwrap_or(0.0);
            let s1 = samples.get(a + 1).copied().unwrap_or(s0);
            s0 + (s1 - s0) * f
        })
        .collect()
}

/// 10 ms fade-in and fade-out at a piece's edges (Dub's `timeline`): no click where pieces and silences join.
fn fade_edges(samples: &mut [f32], sr: u32) {
    let n = ((sr as usize) / 100).min(samples.len() / 2);
    let len = samples.len();
    for k in 0..n {
        let f = k as f32 / n as f32;
        samples[k] *= f;
        samples[len - 1 - k] *= f;
    }
}

/// A soft breath of 0.18–0.26 s (Dub's `generate_breath_sample`), at `level` RMS of the speech it comes before.
fn breath(sr: u32, seed: usize, level: f32) -> Vec<f32> {
    let n = ((0.18 + (seed % 5) as f64 * 0.02) * sr as f64) as usize;
    let mut state: u32 = (seed as u32).wrapping_add(12345);
    let (mut lp, mut hp) = (0.0f32, 0.0f32);
    (0..n)
        .map(|i| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((state >> 9) as f32 / 8388608.0) - 1.0;
            lp += 0.35 * (noise - lp);
            hp += 0.12 * (lp - hp);
            let at = i as f32 / n as f32;
            let env = if at < 0.35 { (at / 0.35).powf(1.5) } else { ((1.0 - at) / 0.65).powf(1.2) };
            (lp - hp) * env * 0.75 * level
        })
        .collect()
}

/// The words a cloud engine is given for one `Piece::Say`: the same adapter the recognition verdict reads the block
/// through, so a direction note dropped from the check is dropped from the request too.
fn cloud_say(text: &str, lang: &str, engine: &str) -> String {
    stx::for_engine(text, lang, engine).0
}

/// Звук одного блока: фразы синтезом, паузы тишиной. Возвращает сэмплы (SR), что разметки проигнорировано и сводку.
/// Блок облаком: фраза за фразой, паузы и темп — как у Higgs. OpenRouter — своим клиентом, fal и Runware — через
/// каталог (`cloud`), с ручкой задачи на диске до ответа и ценой в журнале расходов.
fn synth_block_cloud(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
    let provider = project.engine_of(b);
    let google = if provider == "google" { Some(crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?) } else { None };
    let (model, voice) = if let Some(g) = &google {
        (g.model.clone(), g.voice.clone())
    } else if provider == "openrouter" {
        crate::app::voice_synthesis::model_and_voice(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?
    } else {
        let model = project.settings.cloud_model.trim().to_string();
        if model.is_empty() {
            return Err(t!("cloud-no-model-chosen", provider = provider.to_string()));
        }
        let voice = project.settings.cloud_values.iter().find(|(k, _)| k.to_lowercase().contains("voice")).and_then(|(_, v)| v.as_str()).unwrap_or_default().to_string();
        (model, voice)
    };
    let entries = dictionary(p, project);
    let stress = sp::stress_applies(project, b, &b.text);
    let prepared = match spoken {
        Some(_) => None,
        None => Some(preparation::prepare(&b.text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), Some(voice.as_str()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?),
    };
    let text = spoken.map(str::to_string).or_else(|| prepared.as_ref().map(|p| p.text.clone())).ok_or_else(|| t!("speech-block-silent"))?;
    let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
    let (mut out, mut rate, started) = (Vec::new(), 1.0f64, std::time::Instant::now());
    let (mut cost, mut estimate) = (None::<f64>, None::<f64>);
    let live = crate::speech::live::Phrase::begin(pid, &b.id);
    live.voiced(&p.workspace, &format!("{}|{voice}", project.engine_of(b)), voice_norm(project, Some(voice.as_str()).filter(|v| !v.is_empty())).lufs);
    for (k, piece) in stx::pieces(&text).into_iter().enumerate() {
        match piece {
            Piece::Pause(ms) => {
                live.pause(ms, SR);
                out.extend(std::iter::repeat_n(0.0, (SR as u64 * ms as u64 / 1000) as usize))
            }
            Piece::Rate(r) => rate = r,
            Piece::Say(text) => {
                let say = cloud_say(&text, &lang, project.engine_of(b));
                if say.trim().is_empty() {
                    continue;
                }
                let samples = if let Some(g) = &google {
                    let (samples, est) = crate::app::google::phrase(&p.repo_root, &p.models_root, &p.workspace.join(pid), pid, g, &say, b.direction.trim(), n)?;
                    estimate = match (estimate, est) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    samples
                } else if provider == "openrouter" {
                    crate::app::costs::check_limit(&p.repo_root, &p.models_root, None)?;
                    let samples = crate::app::voice_synthesis::synth(&say, &model, &voice, b.direction.trim())?;
                    crate::app::costs::record(&p.repo_root, crate::app::costs::Spent { at: chrono::Utc::now().timestamp_millis(), day: chrono::Local::now().format("%Y-%m-%d").to_string(), project: pid.to_string(), provider: "openrouter".into(), model: model.clone(), task: "speech".into(), cost_source: "unknown".into(), origin: crate::app::current_actor(), ..Default::default() });
                    samples
                } else {
                    let handle = p.workspace.join(pid).join("cloud").join(format!("{}-{n}-{k}.json", b.id));
                    let run = crate::app::remote::Run { repo_root: &p.repo_root, models_root: &p.models_root, project: pid, task: vs_providers::Task::Speech, handle_file: &handle };
                    let (samples, done) = crate::app::remote::speak(&run, provider, &model, &project.settings.cloud_values, &say)?;
                    cost = match (cost, done.cost) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    estimate = match (estimate, done.estimate) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) };
                    samples
                };
                let samples = if (rate - 1.0).abs() > 1e-3 { at_rate(&samples, rate)? } else { samples };
                live.chunk(&samples, SR);
                out.extend(samples);
            }
        }
    }
    if out.is_empty() {
        return Err(t!("speech-block-silent"));
    }
    let fitted = fit_to_cue(project, b, out)?;
    let tidy = crate::audio::trim::tidy(&fitted.samples, SR).samples.len() as f64 / SR as f64;
    let tidy_pauses = project.settings.tidy_pauses.then(|| {
        if crate::text::markup::has_explicit_pause(&b.text) {
            crate::audio::trim::tidy_keeping_pauses(&fitted.samples, SR).samples.len() as f64 / SR as f64
        } else {
            tidy
        }
    });
    let take = Take {
        n,
        created: sp::now(),
        source: "cloud".into(),
        synth_secs: started.elapsed().as_secs_f64(),
        duration: fitted.samples.len() as f64 / SR as f64,
        tidy: Some(tidy),
        tidy_pauses,
        text: b.text.clone(),
        direction: b.direction.clone(),
        // the pauses this synthesis inserted between the phrases: its sound carries them, and the check subtracts them
        inserted_silence: Some(stx::written_pause(&b.text).inserted_s),
        voice: voice.clone(),
        engine: format!("{provider}:{model}"),
        fit_stretch: fitted.stretch,
        fit_lead: fitted.lead,
        fit_over: fitted.over,
        native_speed: 1.0,
        cost,
        estimate,
        first_ms: live.first_ms(),
        heard_ms: live.heard_ms(),
        ..Default::default()
    };
    time_aloud(&live, &take);
    live.end(true);
    Ok((fitted.samples, prepared.as_ref().map(|p| serde_json::to_value(&p.ignored).unwrap_or(Value::Null)).unwrap_or(Value::Null), take))
}

/// Gemini: фразы всех блоков задачи, которые будут озвучены, заранее в кэш — обычными запросами в несколько потоков
/// или пачкой, по режиму; синтез блоков берёт звук оттуда. Фразы собираются тем же разбором, что и в
/// `synth_block_cloud`, с номерами дублей, которые получат блоки (`takes` на блок при нескольких дублях).
fn google_prefetch(p: &SpeechPaths, pid: &str, ids: &[String], force: bool, takes: u32, progress: &dyn Fn(Value)) -> Result<(), String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let g = crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?;
    let entries = dictionary(p, &project);
    let mut keys = keys(p, &project);
    let mut phrases = Vec::new();
    for b in project.blocks().filter(|b| ids.contains(&b.id) && project.engine_of(b) == "google") {
        let state = sp::status(b, &keys.remove(&b.id).unwrap_or_default());
        if state == "skipped" || (!force && state == "ready") {
            continue;
        }
        let stress = sp::stress_applies(&project, b, &b.text);
        let prepared = preparation::prepare(&b.text, &prep_opts(p, &project, project.lang_of(b), project.engine_of(b), Some(g.voice.as_str()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?;
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
        let first = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        for piece in stx::pieces(&prepared.text) {
            if let Piece::Say(text) = piece {
                let say = cloud_say(&text, &lang, project.engine_of(b));
                if !say.trim().is_empty() {
                    for n in first..first + takes.max(1) {
                        phrases.push(crate::app::google::Want { text: say.clone(), style: b.direction.trim().to_string(), n });
                    }
                }
            }
        }
    }
    if phrases.is_empty() {
        return Ok(());
    }
    crate::app::google::prefetch(&p.repo_root, &p.models_root, &p.workspace.join(pid), pid, &g, &phrases, progress).map(|_| ())
}

fn synth_block(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32) -> Result<(Vec<f32>, Value, Take), String> {
    synth_block_spoken(p, pid, project, b, n, None)
}

/// `spoken` — the prepared text to voice instead of the block's own preparation (a fragment's phrase prepared with its
/// block's context); `None` prepares the block as it is.
fn synth_block_spoken(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
    if crate::engines::is_cloud(project.engine_of(b)) {
        return synth_block_cloud(p, pid, project, b, n, spoken);
    }
    synth_block_with_spoken(p, pid, project, b, n, &dictionary(p, project), spoken)
}

/// A block voiced locally with these dictionary rules.
fn synth_block_with(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, entries: &[crate::text::pron_dict::Entry]) -> Result<(Vec<f32>, Value, Take), String> {
    synth_block_with_spoken(p, pid, project, b, n, entries, None)
}

fn synth_block_with_spoken(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
    let own = project.engine_of(b);
    let drama = own == crate::engines::models::DRAMA_TTS;
    let manifest = crate::engines::get(own);
    let presets: Vec<&str> = manifest.as_ref().map(|m| m.presets.iter().map(|p| p.id).collect()).unwrap_or_default();
    let voice = project.voice_of(b);
    if drama && voice.is_none() {
        return Err(t!("drama-needs-voice"));
    }
    if own == crate::engines::qwen_tts::ENGINE_STRESS && voice.is_none() {
        return Err(t!("render-qwen-stress-needs-voice"));
    }
    // an engine with its own voices speaks one of them; a library voice there is cloned when the engine clones,
    // otherwise named, not quietly swapped
    let clones_too = manifest.as_ref().is_some_and(|m| m.clone != "none");
    let preset = match (presets.is_empty(), voice.as_deref()) {
        (true, _) => None,
        (false, None) => presets.first().map(|v| v.to_string()),
        (false, Some(v)) if presets.contains(&v) => Some(v.to_string()),
        (false, Some(_)) if clones_too => None,
        (false, Some(v)) => return Err(t!("speech-voice-not-preset", voice = v.to_string(), engine = manifest.as_ref().map_or("", |m| m.name).to_string())),
    };
    let limit = if own == crate::engines::qwen_tts::ENGINE_STRESS { ref_limit(&p.models_root).min(crate::engines::qwen_tts::STRESS_REF_SECS) } else { ref_limit(&p.models_root) };
    let clones = preset.is_none();
    let continues = manifest.as_ref().is_some_and(|m| m.continuation);
    let own_ref = b.own_ref.as_ref().filter(|r| clones && !r.file.is_empty());
    let continued = sp::continuation_source(project, b).filter(|(_, t)| own_ref.is_none() && clones && continues && t.duration > 0.5 && t.duration <= limit + 0.5);
    if let (None, None, Some(v)) = (own_ref, &continued, voice.as_deref().filter(|_| clones)) {
        let vp = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
        // a reference without its text is heard here, as «Recognise the reference text» would do
        if crate::voices::read_transcript(&p.voices_dir, v).is_none_or(|t| t.trim().is_empty()) {
            crate::voices::transcribe_in(&vp, v, project.lang_of(b), &|_| {})?;
        }
        crate::voices::ensure_words(&vp, v, limit)?;
    }
    let reference = match (own_ref, continued, voice.as_deref().filter(|_| clones)) {
        (Some(r), _, _) => Some(own_reference(&p.workspace.join(pid), r, limit)?),
        (None, Some((src, take)), _) => Some(continuation_ref(&takes_dir(p, pid), take, &take_transcript(p, project, src, take, entries)?)?),
        (None, None, Some(v)) => Some(crate::voices::prepare_reference(&p.voices_dir, v, limit, n)?),
        (None, None, None) => None,
    };
    if drama && reference.as_ref().is_some_and(|(_, text)| text.as_deref().is_none_or(|t| t.trim().is_empty())) {
        return Err(match voice.as_deref().filter(|_| own_ref.is_none()) {
            Some(v) if crate::voices::read_transcript(&p.voices_dir, v).is_some() => t!("drama-voice-no-piece", name = v.to_string(), secs = format!("{limit:.0}")),
            Some(v) => t!("drama-voice-no-text", name = v.to_string()),
            None => t!("render-drama-no-ref-text"),
        });
    }
    crate::jobs::check_cancelled()?;
    let engine = if drama {
        tts_host::drama(&p.models_root)?
    } else if own == crate::engines::supertonic::ENGINE {
        tts_host::supertonic(&p.repo_root, &p.models_root)?
    } else if crate::engines::qwen_tts::is_engine(own) {
        tts_host::qwen(&p.models_root, preset.is_none(), own == crate::engines::qwen_tts::ENGINE_STRESS)?
    } else if own == crate::engines::audio8::ENGINE {
        tts_host::audio8(&p.repo_root, &p.models_root)?
    } else {
        tts_host::higgs(&p.repo_root, &p.models_root)?
    };
    crate::jobs::check_cancelled()?;
    let lang = match project.lang_of(b) {
        "auto" => "",
        own => own,
    };
    let mut ignored = stx::Ignored::default();
    let (mut secs, mut retried, mut flawed) = (0.0, Vec::<String>::new(), Vec::<String>::new());
    let fresh = seed_for(&b.id, n);
    let mut params = take_params(project.params_of(b), n);
    let base_speed = params.speed.max(1e-6);
    let mut native_speed;
    if let Some(seed) = REPEAT_SEED.with(|s| s.get()) {
        params.seed_mode = "fixed".into();
        params.seed = seed % tts_host::SEED_RANGE;
    }
    let stress = sp::stress_applies(project, b, &b.text);
    let prepared = match spoken {
        Some(_) => None,
        None => Some(preparation::prepare(&b.text, &prep_opts(p, project, project.lang_of(b), own, voice.as_deref(), entries, stress)).map_err(|e| t!("stress-failed", detail = e))?),
    };
    let text = spoken.map(str::to_string).or_else(|| prepared.as_ref().map(|p| p.text.clone())).ok_or_else(|| t!("speech-block-silent"))?;
    let max_chars = manifest.as_ref().map_or(usize::MAX, |m| m.max_chars.max(1));
    let speeds = manifest.as_ref().is_some_and(|m| m.params.iter().any(|s| s.key == "speed"));
    if let Some(ahead) = tempo_ahead(project, b).filter(|_| speeds) {
        params.speed = (params.speed * ahead).min(SPEED_MAX);
    }
    // what the take's engine speed is against the block's own: `fit_stretch` does not record this, and a fragment spliced
    // into the take must be voiced at this tempo to sound like the audio it stands among
    native_speed = (params.speed / base_speed).max(1.0);
    let live = std::sync::Arc::new(crate::speech::live::Phrase::begin(pid, &b.id));
    let said_in = preset.clone().or_else(|| voice.clone()).unwrap_or_default();
    live.voiced(&p.workspace, &format!("{own}|{said_in}"), voice_norm(project, voice.as_deref()).lufs);
    let mut render = |params: &tts_host::Params, salt: u64, live: Option<&std::sync::Arc<crate::speech::live::Phrase>>| -> Result<(Vec<f32>, u64, f64), String> {
        let mut out: Vec<f32> = Vec::new();
        let (mut seed, mut temperature) = (0u64, params.temperature);
        let mut rate = 1.0f64;
        for (k, piece) in stx::pieces(&text).into_iter().enumerate() {
            match piece {
                Piece::Pause(ms) => {
                    if let Some(l) = live {
                        l.pause(ms, SR);
                    }
                    out.extend(std::iter::repeat_n(0.0, (SR as u64 * ms as u64 / 1000) as usize))
                }
                Piece::Rate(r) => rate = r,
                Piece::Say(text) => {
                    let retimed = (rate - 1.0).abs() > 1e-3;
                    let (say, ig) = stx::for_engine(&text, lang, own);
                    ignored.accent |= ig.accent;
                    ignored.phonemes |= ig.phonemes;
                    ignored.stress |= ig.stress;
                    if say.is_empty() {
                        continue;
                    }
                    let cut = stx::phrases(&say, max_chars);
                    for (j, (phrase, gap)) in cut.iter().enumerate() {
                        // a cut between words is no pause: the pieces meet with a crossfade instead of a gap
                        let joined = *gap == stx::WORD_GAP_MS;
                        let joins_next = cut.get(j + 1).is_some_and(|(_, g)| *g == stx::WORD_GAP_MS);
                        if *gap > 0 && !joined {
                            if let Some(l) = live {
                                l.pause(*gap, SR);
                            }
                            out.extend(std::iter::repeat_n(0.0, (SR * gap / 1000) as usize));
                        }
                        // Drama 3 читает указание стилевой приставкой строки: `[тихо и устало] текст`
                        let styled = Some(b.direction.trim()).filter(|d| drama && !d.is_empty()).map(|d| format!("[{d}] {phrase}"));
                        let recommended = crate::engines::recommended_sampling(own, params);
                        let req = tts_host::Request {
                            pace: if speeds { tts_host::pace_of(params.speed) } else { 1.0 },
                            text: styled.as_deref().unwrap_or(phrase),
                            lang,
                            ref_wav: reference.as_ref().map(|(w, _)| w.as_path()),
                            ref_text: reference.as_ref().and_then(|(_, t)| t.as_deref()),
                            preset: preset.as_deref(),
                            instruct: Some(b.direction.trim()).filter(|d| !d.is_empty() && crate::engines::qwen_tts::is_engine(own)),
                            params,
                            recommended: &recommended,
                            fresh_seed: fresh.wrapping_add(salt).wrapping_add(k as u64).wrapping_add((j as u64) << 32),
                            live: live.filter(|_| !retimed).cloned(),
                        };
                        let s = tts_host::synth(&engine, &req)?;
                        if (k == 0 && j == 0) || seed == 0 {
                            seed = s.seed;
                            temperature = s.temperature;
                        }
                        secs += s.seconds;
                        retried.extend(s.defects.iter().map(|d| d.to_string()));
                        flawed.extend(s.flawed.map(str::to_string).filter(|d| !flawed.contains(d)));
                        let mut samples = resample_to(s.samples, s.sr);
                        if joined || joins_next {
                            samples = crate::audio::trim::trim_edges(&samples, SR).0;
                        } else {
                            fade_edges(&mut samples, SR);
                        }
                        let samples = if retimed { at_rate(&samples, rate)? } else { samples };
                        if retimed {
                            if let Some(l) = live {
                                l.chunk(&samples, SR);
                            }
                        }
                        if joined {
                            crate::audio::trim::crossfade_join(&mut out, &samples, SR);
                        } else {
                            out.extend(samples);
                        }
                    }
                }
            }
        }
        Ok((out, seed, temperature))
    };
    let (out, mut seed, mut temperature) = render(&params, 0, Some(&live))?;
    if out.is_empty() {
        return Err(t!("speech-block-silent"));
    }
    let mut fitted = fit_to_cue(project, b, out)?;
    if fitted.over {
        // the fitplan ladder of Dub: once more, faster while the engine's speed has room, else another seed
        let mut again = params.clone();
        if speeds && params.speed < SPEED_MAX {
            again.speed = (params.speed * fitted.needed / fitted.stretch.max(1.0)).min(SPEED_MAX);
        } else {
            again.seed_mode = "random".into();
        }
        let (second, s2, t2) = render(&again, FIT_RETRY_SALT, None)?;
        retried.push("fit".to_string());
        let second = fit_to_cue(project, b, second)?;
        if !second.samples.is_empty() && second.needed < fitted.needed {
            (fitted, params, seed, temperature) = (second, again, s2, t2);
            native_speed = (params.speed / base_speed).max(1.0);
            live.restart();
            live.chunk(&fitted.samples, SR);
        }
    }
    ignored.stress = stx::has_stress(&b.text) && !manifest.as_ref().is_some_and(|m| m.reads.stress);
    let out = fitted.samples;
    let tidy = crate::audio::trim::tidy(&out, SR).samples.len() as f64 / SR as f64;
    let tidy_pauses = project.settings.tidy_pauses.then(|| {
        if crate::text::markup::has_explicit_pause(&b.text) {
            crate::audio::trim::tidy_keeping_pauses(&out, SR).samples.len() as f64 / SR as f64
        } else {
            tidy
        }
    });
    let take = Take {
        n,
        seed,
        temperature,
        created: sp::now(),
        source: "synth".into(),
        synth_secs: secs,
        retried,
        duration: out.len() as f64 / SR as f64,
        tidy: Some(tidy),
        tidy_pauses,
        text: b.text.clone(),
        direction: b.direction.clone(),
        inserted_silence: Some(stx::written_pause(&b.text).inserted_s),
        top_k: params.top_k,
        top_p: params.top_p,
        max_tokens: params.max_tokens,
        voice: b.own_ref.as_ref().filter(|r| clones && !r.file.is_empty()).map(|r| format!("ref:{}", r.file)).or_else(|| preset.clone()).or_else(|| voice.clone()).unwrap_or_default(),
        engine: engine_tag(p, project, own),
        fit_stretch: fitted.stretch,
        fit_lead: fitted.lead,
        fit_over: fitted.over,
        native_speed,
        first_ms: live.first_ms(),
        heard_ms: live.heard_ms(),
        qc: marked(None, &flawed),
        flawed,
        ..Default::default()
    };
    time_aloud(&live, &take);
    live.end(true);
    Ok((out, prepared.as_ref().map(|p| serde_json::to_value(&p.ignored).unwrap_or(Value::Null)).unwrap_or_else(|| serde_json::to_value(&ignored).unwrap_or(Value::Null)), take))
}

struct Fitted {
    samples: Vec<f32>,
    stretch: f64,
    lead: f64,
    over: bool,
    /// Во сколько раз клип длиннее места, что ему нашлось; 1 — влез без ускорения.
    needed: f64,
}

/// Быстрее этого движок со скоростью речи не разгоняется подгонкой.
const SPEED_MAX: f64 = 1.6;
/// Сдвиг сида повтора подгонки, чтобы повтор не совпал с первым синтезом.
const FIT_RETRY_SALT: u64 = 0x5eed_f17;

/// Место реплики блока в проекте по таймкодам: слот от её начала до следующей, сколько тишины перед ней и правила.
fn cue_slot(project: &SpeechProject, b: &Block) -> Option<(dub_core::fit::Slot, f64, dub_core::fit::FitRules)> {
    let (true, Some(start), Some(end)) = (project.settings.timeline, b.start, b.end) else { return None };
    let timed: Vec<&Block> = project.blocks().filter(|x| !x.hidden && x.start.is_some()).collect();
    let at = timed.iter().position(|x| x.id == b.id);
    let next_start = at.and_then(|i| timed.get(i + 1)).and_then(|x| x.start).unwrap_or(end.max(start) + 3600.0);
    let prev_end = at.and_then(|i| i.checked_sub(1)).and_then(|i| timed.get(i)).and_then(|x| x.end).unwrap_or(0.0);
    let rules = dub_core::fit::FitRules {
        speech_rate_on: false,
        qc_duration: true,
        max_stretch: project.settings.max_stretch,
        lead_into_silence: project.settings.lead_into_silence,
    };
    Some((dub_core::fit::slot(start, end, start, next_start, &rules), (start - prev_end).max(0.0), rules))
}

/// Темп заранее (подгонка Dub): во сколько раз быстрее говорить, чтобы текст по оценке длины влез в реплику вместе с
/// тишиной перед ней; None — влезает и так.
fn tempo_ahead(project: &SpeechProject, b: &Block) -> Option<f64> {
    let (slot, free, rules) = cue_slot(project, b)?;
    let lang = match project.lang_of(b) { "auto" => if crate::engines::stress::is_russian(&b.text, "auto") { "ru" } else { "en" }, own => own };
    let est = dub_core::fit::estimate(&crate::speech::text::visible(&b.text), dub_core::fit::table_cps(lang));
    let room = slot.target + dub_core::fit::lead(est, &slot, free, &rules);
    (room > 0.0 && est > room).then(|| (est / room).min(SPEED_MAX))
}

/// В проекте по таймкодам — уложить клип в его реплику (механизм подгонки Dub): до начала следующей реплики;
/// не влезает — начать раньше, в тишину перед репликой; ещё не влезает — ускорить до предела; дальше — пометить.
fn fit_to_cue(project: &SpeechProject, b: &Block, samples: Vec<f32>) -> Result<Fitted, String> {
    let clip = samples.len() as f64 / SR as f64;
    fit_to_cue_clip(project, b, samples, clip, 1.0)
}

/// `fit_to_cue` with the clip's measured length separate from its samples (a fragment whose trim hides part of them) and
/// the stretch the audio already carries (the take a fragment stands in). `already` limits what of the cap is left for
/// this fit; the take's recorded `fit_stretch` is `already` times the result.
fn fit_to_cue_clip(project: &SpeechProject, b: &Block, samples: Vec<f32>, clip: f64, already: f64) -> Result<Fitted, String> {
    let Some((slot, free, rules)) = cue_slot(project, b) else { return Ok(Fitted { samples, stretch: 1.0, lead: 0.0, over: false, needed: 1.0 }) };
    let lead = dub_core::fit::lead(clip, &slot, free, &rules);
    let needed = dub_core::fit::needed(clip, slot.target + lead);
    if needed <= 1.0 + 1e-6 {
        return Ok(Fitted { samples, stretch: 1.0, lead, over: false, needed });
    }
    let cap = (slot.cap / already.max(1.0)).max(1.0);
    let stretch = needed.min(cap);
    let samples = at_rate(&samples, stretch)?;
    Ok(Fitted { samples, stretch, lead, over: dub_core::fit::over(needed, cap), needed })
}

/// The seconds of silence the text asks for before its first spoken piece and after its last one.
fn edge_pauses(text: &str) -> (f64, f64) {
    use crate::text::markup::Piece;
    let pieces = crate::text::markup::pieces(text);
    let sum = |pieces: &[Piece]| pieces.iter().filter_map(|p| if let Piece::Pause(ms) = p { Some(*ms) } else { None }).sum::<u32>() as f64 / 1000.0;
    match (pieces.iter().position(|p| matches!(p, Piece::Say(_))), pieces.iter().rposition(|p| matches!(p, Piece::Say(_)))) {
        (Some(first), Some(last)) => (sum(&pieces[..first]), sum(&pieces[last + 1..])),
        _ => (0.0, 0.0),
    }
}

/// `samples` with the pauses the text asked for at its edges kept: the edge trim leaves a 60 ms margin of a silent edge, the
/// rest of a requested pause is put back, so the take sounds the pause its text names.
fn keep_edge_pauses(mut samples: Vec<f32>, lead: f64, tail: f64, sr: u32) -> Vec<f32> {
    const EDGE_MARGIN: f64 = 0.060;
    let pad = |want: f64| (((want - EDGE_MARGIN).max(0.0)) * sr as f64).round() as usize;
    let lead = pad(lead);
    if lead > 0 {
        let mut with = vec![0.0f32; lead];
        with.extend_from_slice(&samples);
        samples = with;
    }
    let tail = pad(tail);
    if tail > 0 {
        samples.extend(std::iter::repeat_n(0.0f32, tail));
    }
    samples
}

/// Where a kept recording's length stands against its block's cue: it is not stretched (the recording is kept as it was
/// made), but one longer than its slot is marked `fit_over` so the export does not slide the block after it silently.
pub(crate) fn kept_fit(project: &SpeechProject, b: &Block, clip: f64) -> (f64, bool) {
    let Some((slot, free, rules)) = cue_slot(project, b) else { return (0.0, false) };
    let lead = dub_core::fit::lead(clip, &slot, free, &rules);
    let needed = dub_core::fit::needed(clip, slot.target + lead);
    (lead, needed > 1.0 + 1e-6)
}

/// Реф реплики из `refs/` проекта: целиком (продолжение клипа) или его начало до предела рефа.
fn own_reference(project_dir: &Path, r: &sp::OwnRef, limit: f64) -> Result<(PathBuf, Option<String>), String> {
    let src = project_dir.join("refs").join(&r.file);
    if !src.is_file() {
        return Err(t!("speech-own-ref-missing", file = r.file.clone()));
    }
    let text = Some(r.text.trim().to_string()).filter(|t| !t.is_empty());
    if r.whole || crate::audio::media::duration(&src)? <= limit + 0.5 {
        return Ok((src, text));
    }
    let cut = project_dir.join("refs").join(format!(".{}-{limit:.1}.wav", r.file.trim_end_matches(".wav")));
    if !cut.is_file() {
        crate::audio::media::trim_ref(&src, &cut, 0.0, limit)?;
    }
    // a cut reference no longer says the whole transcript, so the engine clones the timbre without it
    Ok((cut, None))
}

/// Реф продолжения: дубль предыдущего блока (24 кГц моно) и транскрипт того, что в нём сказано.
fn continuation_ref(takes: &Path, take: &sp::Take, transcript: &str) -> Result<(PathBuf, Option<String>), String> {
    let src = takes.join(&take.file);
    let wav = takes.join(format!(".ref-{}.wav", take.file.trim_end_matches(".flac")));
    if !wav.is_file() {
        crate::audio::media::extract_audio(&src, &wav, SR, 1)?;
    }
    let said = transcript.trim().to_string();
    Ok((wav, (!said.is_empty()).then_some(said)))
}

/// What a take's audio says: the words its engine was given, projected with the engine the take names — the visible
/// words for a cloud provider, the adapter output for a local engine — the way that engine read the text it was given,
/// so a block whose engine or voice changed does not read the take's audio as what its new engine would make of it.
fn take_transcript(p: &SpeechPaths, project: &SpeechProject, b: &Block, take: &Take, entries: &[crate::text::pron_dict::Entry]) -> Result<String, String> {
    let lang = project.lang_of(b);
    let engine = take_engine(project, b, take);
    let voice = project.voice_of(b);
    let stress = sp::stress_applies(project, b, &take.text);
    let prepared = preparation::prepare(&take.text, &prep_opts(p, project, lang, engine, voice.as_deref(), entries, stress)).map_err(|e| t!("stress-failed", detail = e))?;
    let spoken = if crate::engines::is_cloud(engine) { cloud_visible(&prepared) } else { prepared.engine_text };
    Ok(stx::visible(&spoken))
}

/// The engine a take was voiced with, from the tag recorded on it (`higgs:q8_0`, `google:gemini-2.5-flash:Zephyr`); a
/// take that names no engine the app has is read with the block's engine.
fn take_engine<'a>(project: &'a SpeechProject, b: &'a Block, take: &'a Take) -> &'a str {
    let named = take.engine.split(':').next().unwrap_or_default();
    if crate::engines::get(named).is_some() { named } else { project.engine_of(b) }
}

/// Фраза в темпе `rate` (atempo ffmpeg, как подгонка длины в Dub): высота голоса не меняется.
fn at_rate(samples: &[f32], rate: f64) -> Result<Vec<f32>, String> {
    let dir = tempfile::Builder::new().prefix("rate-").tempdir().map_err(|e| e.to_string())?;
    let src = dir.path().join("in.wav");
    let dst = dir.path().join("out.wav");
    crate::audio::wavio::write_mono_f32(&src, samples, SR)?;
    crate::audio::media::time_stretch(&src, &dst, rate)?;
    let (out, sr) = crate::audio::wavio::read_mono_f32(&dst)?;
    Ok(resample_to(out, sr as i32))
}

/// Параметры дубля `n`: при сиде «+1» / «−1» сид сдвигается на номер дубля и дальше фиксирован.
fn take_params(base: &tts_host::Params, n: u32) -> tts_host::Params {
    let mut p = base.clone();
    let range = tts_host::SEED_RANGE;
    let shift = u64::from(n.saturating_sub(1)) % range;
    match p.seed_mode.as_str() {
        "inc" => p.seed = (p.seed + shift) % range,
        "dec" => p.seed = (p.seed + range - shift) % range,
        _ => {}
    }
    p
}

/// A dictionary rule tried by ear: the phrase as written (no dictionaries) and with this one rule, in the voice asked or
/// the project's, by the project's local engine. The audio is kept in the project's `tries/` by what it was made of.
pub fn try_rule(p: &SpeechPaths, pid: &str, phrase: &str, rule: crate::text::pron_dict::Entry, voice: Option<String>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = Block { id: "try".into(), voice: voice.filter(|v| !v.trim().is_empty()), text: phrase.trim().to_string(), ..Default::default() };
    if crate::engines::is_cloud(project.engine_of(&b)) {
        return Err(t!("dict-try-local-only"));
    }
    if b.text.is_empty() {
        return Err(t!("dict-try-empty"));
    }
    let rule = crate::text::pron_dict::Entry { enabled: true, ..rule };
    let dir = p.workspace.join(pid).join("tries");
    let voice_of = project.voice_of(&b).unwrap_or_default();
    let mut out = json!({});
    for (name, entries) in [("before", Vec::new()), ("after", vec![rule])] {
        let stress = sp::stress_applies(&project, &b, &b.text);
        let read = preparation::prepare(&b.text, &prep_opts(p, &project, project.lang_of(&b), project.engine_of(&b), Some(voice_of.as_str()).filter(|v| !v.is_empty()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?.text;
        let made_of = format!("{read}|{voice_of}|{}|{}|{}", project.engine_of(&b), higgs_quant(p), serde_json::to_string(project.params_of(&b)).unwrap_or_default());
        let file = format!("{}.flac", &blake3::hash(made_of.as_bytes()).to_hex()[..20]);
        let path = dir.join(&file);
        if !path.is_file() {
            progress(json!({ "type": "progress", "stage": "speech_synth", "msg": if name == "before" { t!("dict-try-before") } else { t!("dict-try-after") } }));
            let (samples, _, _) = synth_block_with(p, pid, &project, &b, 1, &entries)?;
            write_flac(&samples, &path)?;
        }
        out[name] = json!({ "file": file, "text": read });
    }
    Ok(out)
}

pub(crate) fn write_flac(samples: &[f32], dst: &Path) -> Result<(), String> {
    let dir = dst.parent().expect("a folder");
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let wav = dir.join(format!(".{}.wav", sp::new_id()));
    crate::audio::wavio::write_mono_f32(&wav, samples, SR)?;
    let made = crate::audio::media::encode_audio(&wav, dst, "flac", false);
    let _ = std::fs::remove_file(&wav);
    made
}

/// Какие блоки озвучивать: `ids` — эти (нет — все), `from` — начиная с этого (Play until end), `force` — и готовые
/// (новый дубль), иначе только `pending`, `stale` и `failed`.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Scope {
    pub ids: Option<Vec<String>>,
    pub from: Option<String>,
    pub force: bool,
    /// Повтор с теми же параметрами: сид дубля, по которому повторяют.
    #[serde(default)]
    pub seed: Option<u64>,
}

/// Запрос озвучки, вставший в очередь, пока проект озвучивается.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Queued {
    pub n: u64,
    pub scope: Scope,
    pub added: u64,
}

/// Очереди озвучки по проектам. `None` — задача проекта уже заканчивается: новые запросы ставятся новой задачей.
pub static QUEUE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Option<Vec<Queued>>>>> = std::sync::LazyLock::new(Default::default);

pub fn queue_of(pid: &str) -> Vec<Queued> {
    QUEUE.lock().map(|q| q.get(pid).cloned().flatten().unwrap_or_default()).unwrap_or_default()
}

/// Встать в очередь работающей задачи проекта; `None` — задачи нет или она уже заканчивается.
pub fn try_queue(pid: &str, scope: &Scope) -> Option<u64> {
    let mut q = QUEUE.lock().ok()?;
    let list = q.get_mut(pid)?.as_mut()?;
    let n = list.iter().map(|x| x.n).max().unwrap_or(0) + 1;
    list.push(Queued { n, scope: scope.clone(), added: sp::now() });
    Some(n)
}

pub fn unqueue(pid: &str, n: Option<u64>) -> usize {
    let Ok(mut q) = QUEUE.lock() else { return 0 };
    let Some(Some(list)) = q.get_mut(pid) else { return 0 };
    let before = list.len();
    list.retain(|x| n.is_some_and(|n| x.n != n));
    before - list.len()
}

/// Whether project `pid` is being voiced now.
pub fn voicing(pid: &str) -> bool {
    QUEUE.lock().is_ok_and(|q| q.contains_key(pid))
}

thread_local! {
    /// Сид повтора «с теми же параметрами» для текущей задачи.
    static REPEAT_SEED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Озвучить один блок `count` дублями и записать их в проект; номера новых дублей. Ошибка — в блок.
fn voice_block(p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, progress: &dyn Fn(Value)) -> Result<Vec<u32>, String> {
    let mut made = Vec::new();
    for _ in 0..count {
        crate::jobs::check_cancelled()?;
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some(b) = project.blocks().find(|b| b.id == id).cloned() else { return Ok(made) };
        let key = keys(p, &project).remove(id).unwrap_or_default();
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let result = synth_block(p, pid, &project, &b, attempt);
        if result.as_ref().is_err_and(|e| e == crate::jobs::CANCELLED) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        let kept = crate::speech::edit(&p.workspace, pid, |fresh| -> Option<Result<(u32, Value), String>> {
            let block = fresh.block_mut(id)?;
            Some(match result {
                Ok((samples, ignored, mut take)) => {
                    let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
                    let file = format!("{}-{n}.flac", b.id);
                    let path = takes_dir(p, pid).join(&file);
                    let written = write_flac(&samples, &path).and_then(|()| std::fs::metadata(&path).map(|m| m.len()).map_err(|e| e.to_string()));
                    match written {
                        Ok(bytes) => {
                            take.n = n;
                            take.file = file;
                            take.bytes = bytes;
                            take.key = key.clone();
                            take.source = source.into();
                            block.takes.push(take);
                            if block.pinned.is_none() {
                                block.active = Some(n);
                            }
                            block.error = None;
                            Ok((n, ignored))
                        }
                        Err(e) => {
                            block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                            Err(e)
                        }
                    }
                }
                Err(e) => {
                    if e != crate::jobs::CANCELLED {
                        block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                    }
                    Err(e)
                }
            })
        })?;
        match kept {
            None => return Ok(made),
            Some(Ok((n, ignored))) => {
                made.push(n);
                progress(json!({ "type": "progress", "stage": "speech_block_done", "block": id, "ignored": ignored }));
            }
            Some(Err(e)) => return Err(e),
        }
    }
    Ok(made)
}

/// Распознать новые дубли блоков, выбрать лучший по WER; блоки, где проверку не прошёл ни один, — в ответе.
/// Голос рефа и дубля в одном пространстве WeSpeaker: эмбеддинг 16 кГц моно.
fn voice_embedding(embedder: &mut dub_faces::VoiceEmbedder, audio: &Path) -> Result<Vec<f32>, String> {
    let dir = tempfile::Builder::new().prefix("emb-").tempdir().map_err(|e| e.to_string())?;
    let wav = dir.path().join("16k.wav");
    crate::audio::media::to_16k_mono(audio, &wav)?;
    embedder.embed_wav(&wav).map_err(|e| e.to_string())
}

/// Проверить новые дубли блоков: текст — распознаванием (WER), голос — похожестью на реф; лучший по
/// «прошёл всё → WER → похожесть» становится активным; блоки, где не прошёл ни один, — в ответе.
/// Дубль, где вместо речи музыка или шум: его звук в 16 кГц через Silero VAD.
fn non_speech(p: &SpeechPaths, file: &Path) -> Result<bool, String> {
    let tmp = tempfile::Builder::new().prefix("vad-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take16.wav");
    crate::audio::media::to_16k_mono(file, &wav)?;
    let (samples, _) = crate::audio::wavio::read_mono_f32(&wav)?;
    let probs = crate::engines::vad::probabilities(&p.models_root, &samples)?;
    Ok(crate::audio::qc::non_speech(&samples, &probs, crate::engines::vad::FRAME))
}

/// What a voice sounds like elsewhere in the project, from the takes already checked: seconds per syllable (the
/// project's when the voice has too few takes) and loudness (the voice's only).
fn voice_norm(project: &SpeechProject, voice: Option<&str>) -> crate::audio::flags::Norm {
    let (mut rate_v, mut rate_all, mut lufs_v) = (Vec::new(), Vec::new(), Vec::new());
    for b in project.blocks() {
        let same = project.voice_of(b).as_deref() == voice;
        for (q, syl, pauses) in b.takes.iter().filter_map(|t| {
            t.qc.as_ref().map(|q| (q, q.syllables.unwrap_or_else(|| crate::audio::flags::syllables(&t.text)), checked_pauses(t, &t.text)))
        }) {
            if let Some(s) = q.speech_secs.filter(|_| syl >= 6) {
                // the recorded speech length counted the pauses the text wrote inside the take, while the syllables of
                // the baseline are the words alone: the pace of the voice is the words' own. Only silence the synthesis
                // inserts is in the audio: an ellipsis asks for a pause without writing one, and subtracting its timing
                // allowance would teach a faster voice than the take has - and a repaired take keeps only the inserted
                // silence its sound really carries.
                let s = (s - pauses.inserted_inner_s).max(0.1);
                rate_all.push(s / syl as f64);
                if same {
                    rate_v.push(s / syl as f64);
                }
            }
            if let (Some(l), true) = (q.lufs, same) {
                lufs_v.push(l);
            }
        }
    }
    crate::audio::flags::Norm {
        secs_per_syllable: crate::audio::flags::median(rate_v, 5).or_else(|| crate::audio::flags::median(rate_all, 5)),
        lufs: crate::audio::flags::median(lufs_v, 5),
    }
}

/// A take's check with the defects the voicing guard kept it with: they are issues of the take whatever the project
/// checks, so the block shows them for a person to listen to.
fn marked(qc: Option<crate::audio::qc::Check>, flawed: &[String]) -> Option<crate::audio::qc::Check> {
    if flawed.is_empty() {
        return qc;
    }
    let mut check = qc.unwrap_or(crate::audio::qc::Check { passed: true, ..Default::default() });
    for d in flawed {
        if !check.issues.contains(d) {
            check.issues.push(d.clone());
        }
    }
    Some(check)
}

/// How much the speed `b` is asked at stretches its speech (`tts_host::pace_of`); 1 when its engine reads no speed.
fn asked_pace(project: &SpeechProject, b: &Block) -> f64 {
    let speeds = crate::engines::get(project.engine_of(b)).is_some_and(|m| m.params.iter().any(|s| s.key == "speed"));
    if speeds { tts_host::pace_of(project.params_of(b).speed) } else { 1.0 }
}

/// Где кончается звук той части дубля, которую использует проект: последний громкий кадр, но не дальше края `cut`.
/// Звук измерен от начала оставленной части, поэтому начало `cut` возвращается к его секундам. Без замеров звука —
/// край `cut`: обрезанный хвост дефектом не считается.
fn used_sound_end(take: &Take, features: Option<&crate::audio::flags::Features>) -> f64 {
    let (start, end) = take.cut.map_or((0.0, take.duration), |c| (c[0], c[1]));
    features.map_or(end, |f| (f.speech_end_s + start).min(end))
}

/// Whether a take's sound is measured: the flags of `want` are read from it, and recognition judges the tail by where
/// the sound ends, so the words need it even when no flag is asked for.
fn measures_sound(want: &[String], asr_on: bool) -> bool {
    asr_on || !want.is_empty()
}

/// The written silence the retained part of a take can carry, seconds: a trimmed take keeps only the inserted pauses
/// between its phrases, since the pauses at its edges were cut away with them. A take that recorded the inserted silence
/// its sound really has tells that instead: after a repair some of it is cut or replaced, and trimming it afterwards does
/// not bring the source text's pauses back.
fn retained_pause(take: &Take, pauses: crate::text::markup::WrittenPause) -> f64 {
    match take.inserted_silence {
        Some(recorded) if take.cut.is_none() => recorded.max(0.0),
        Some(recorded) => recorded.max(0.0).min(pauses.inserted_inner_s),
        None if take.cut.is_some() => pauses.inserted_inner_s,
        None => pauses.inserted_s,
    }
}

/// The pauses a check may charge a take for: its text's, bounded by the inserted silence its sound really carries (a
/// repaired patch keeps its source text but not the pauses its cuts removed).
fn checked_pauses(take: &Take, text: &str) -> crate::text::markup::WrittenPause {
    let mut pauses = stx::written_pause(text);
    if let Some(recorded) = take.inserted_silence {
        pauses.inserted_s = pauses.inserted_s.min(recorded);
        pauses.inserted_inner_s = pauses.inserted_inner_s.min(recorded);
    }
    pauses
}

/// The inserted silence a repaired take's audio still carries: a cut takes silence where it cuts, but only the written
/// pauses it reaches are lost - a tail cut takes the end pause (a small kept margin stays), a gap cut takes a pause
/// between phrases, at most the longest written one, and never a pause elsewhere. A sentence voiced again keeps the
/// pauses of its own text (the trailing pause is put back by the repair), so only the cuts change the count.
fn surviving_inserted(before: &Take, pauses: crate::text::markup::WrittenPause, edits: &[crate::speech::take_fix::Edit]) -> f64 {
    let mut gap = 0.0;
    let mut tail = false;
    for edit in edits {
        if let crate::speech::take_fix::Edit::Cut { from, to } = edit {
            if *to >= before.duration - 1e-6 {
                tail = true;
            } else {
                // a gap cut joins the phrases of one written pause: it can take no more than the longest pause the text asks
                gap += (to - from).max(0.0).min(pauses.max_s.max(0.0));
            }
        }
    }
    let base = retained_pause(before, pauses);
    if before.cut.is_none() {
        if let Some(recorded) = before.inserted_silence {
            // the predecessor already recorded what its sound carries: this repair can only take from it, never restore a
            // pause an earlier repair removed
            let recorded = recorded.max(0.0);
            let trailing_before = pauses.trailing_s.max(0.0).min(recorded);
            let kept_trailing = if tail { trailing_before.min(crate::speech::take_fix::KEEP) } else { trailing_before };
            let taken_gap = gap.min((recorded - trailing_before).max(0.0));
            return (recorded - trailing_before - taken_gap + kept_trailing).max(0.0);
        }
    }
    if before.cut.is_some() {
        return (base - gap.min(base)).max(0.0);
    }
    let trailing = if tail { pauses.trailing_s.max(0.0).min(crate::speech::take_fix::KEEP) } else { pauses.trailing_s.max(0.0) };
    let inner = (pauses.inserted_inner_s.max(0.0) - gap).max(0.0);
    // pauses at the edges of the take are part of the count but neither inner nor trailing
    let edges = (base - pauses.inserted_inner_s.max(0.0) - pauses.trailing_s.max(0.0)).max(0.0);
    inner + trailing + edges
}

/// The take's sound measured and the flags of `want` it raises (Dub Studio's synthesis defect first), over the part of
/// the take the project uses; its expected length is counted on `spoken`, the take's text as the engine was given it,
/// at the `pace` it was asked at (`asked_pace`), as the voicing guard counts it.
fn sound_flags(take: &Take, spoken: &str, lang: &str, pace: f64, file: &Path, want: &[String], norm: crate::audio::flags::Norm) -> Result<(crate::audio::flags::Features, Vec<String>), String> {
    const SR: u32 = 24_000;
    let tmp = tempfile::Builder::new().prefix("flags-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    crate::audio::media::extract_audio(file, &wav, SR, 1)?;
    let (all, _) = crate::audio::wavio::read_mono_f32(&wav)?;
    let samples = match take.cut {
        Some([a, z]) => {
            let a = ((a * SR as f64) as usize).min(all.len());
            all[a..((z * SR as f64) as usize).clamp(a, all.len())].to_vec()
        }
        None => all,
    };
    let on = |k: &str| want.iter().any(|w| w == k);
    let features = crate::audio::flags::measure(&samples, SR, on("whistle"), on("audio_repeat"));
    // a written pause ([pause 5s] or an ellipsis) is silence the take is meant to carry: it is neither little speech,
    // nor a pause to mend, nor length to measure the words by, nor a runaway or cutoff of the model
    let pause = checked_pauses(take, &take.text);
    let mut raised = crate::audio::flags::flags(&features, want, spoken, norm, pause);
    if on("defect") {
        let chars = stx::visible(spoken).chars().filter(|c| c.is_alphanumeric()).count();
        // the samples are the take's kept part: a written pause the cut removed is not silence they carry
        let written_silence = retained_pause(take, pause);
        if let Some(d) = tts_host::defect(&samples, SR as i32, chars, lang, pace, written_silence) {
            raised.insert(0, d.to_string());
        }
    }
    Ok((features, raised))
}

/// The language a block's take is checked in: the block's own, or under «auto» the one its text is read in
/// (`block_lang`: Russian for a Cyrillic text, as its stresses and numbers are). The check knows the words it expects,
/// so it does not leave their language to be guessed from the sound: a Russian phrase in a voice with an accent was
/// heard as Ukrainian and failed the check. «auto» stays for a text the rules name no language for.
fn take_language(project: &SpeechProject, b: &Block) -> String {
    Some(crate::text::prep::block_lang(&b.text, project.lang_of(b))).filter(|l| !l.is_empty()).unwrap_or_else(|| "auto".into())
}

/// The text a cloud provider is given: the visible words of every spoken piece of the prepared text, pauses left out.
/// The dictionary rules are already applied in `prepared.text`, so the QC reference and the heuristic counts speak the
/// same words the provider was asked for.
fn cloud_visible(prepared: &crate::text::prep::Prepared) -> String {
    stx::pieces(&prepared.text)
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Say(text) => {
                let say = stx::visible(&text);
                (!say.trim().is_empty()).then_some(say)
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `preparation::prepare` с адаптером, который выбрал вызывающий: `speech_engines::prepare` адаптер принимает
/// только свой, а проверке нужен `check_adapter` (без знака ударения), а облаку — `adapter` (без тегов движков).
fn prepare_with(text: &str, o: &preparation::Opts, adapter: crate::text::adapter::Adapter) -> Result<crate::text::prep::Prepared, String> {
    let mut draft = crate::text::prep::prepare(
        text,
        &crate::text::prep::Opts {
            lang: o.lang,
            voice: o.voice,
            engine: o.engine,
            entries: o.entries,
            normalize: o.normalize,
            normalize_off: o.normalize_off,
        },
    );
    if draft.lang == "ru" && o.stress {
        let stressed = crate::engines::stress::shared(o.models_root)?.annotate(&draft.prepared.text)?;
        draft.apply_stress(stressed);
    }
    let manual_stress = draft.manual_stress;
    let mut prepared = draft.finish(adapter);
    prepared.ignored.stress = manual_stress && !crate::engines::get(o.engine).is_some_and(|e| e.reads.stress);
    Ok(prepared)
}

/// The block's text prepared for its engine: `engine_text` is the words it is given, with the pauses and tempo the text
/// asks for still in `text` (a sentence voiced again alone is prepared from its own written text). `stress` says whether
/// the Russian stress model is applied: the voicing does it, a check must not need the model to judge audio it has.
#[cfg(test)]
fn prepared_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str, stress: bool) -> Result<crate::text::prep::Prepared, String> {
    let entries = dictionary(p, project);
    prepare_with(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), project.voice_of(b).as_deref(), &entries, stress), stx::adapter(project.engine_of(b)))
        .map_err(|e| t!("stress-failed", detail = e))
}

/// Whether the projections of a block's sentences add up to the block's own projection: a sentence prepared alone can be
/// given words the whole block was not (a rule anchored to the block's start, a speaker label only a line's start has),
/// and a repair by sentence would then voice words the checked take never said. Whitespace is not a difference: a pause
/// after the last sentence projects to an empty sentence that only adds a space.
fn sentence_projections_add_up(projected: &[String], whole: &str) -> bool {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    words(&projected.join(" ")) == words(whole)
}

/// Whether a projection mismatch must abandon a sentence repair: only a plan that voices a sentence again depends on the
/// sentence words, while a plan that only cuts the existing sound does not.
fn projection_mismatch_needs_whole(projected: &[String], whole: &str, edits: &[crate::speech::take_fix::Edit]) -> bool {
    !sentence_projections_add_up(projected, whole)
        && edits.iter().any(|e| matches!(e, crate::speech::take_fix::Edit::Revoice { .. }))
}

/// The text the engine is given for a block (`text` is the block's text or the text a take was made from): markup, the
/// direction in square brackets and speaker labels the engine does not read are not part of it. A recognition verdict
/// compares the sound to these words, not to the written form, so notes beside the speech are not counted as missed.
fn engine_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str) -> Result<String, String> {
    // the verdict compares words, where the stress mark and ё are levelled; the check must not fail on a machine where
    // RUAccent was removed since the take was voiced, so it prepares the text without the stress model
    checked_text_of(p, project, b, text, false)
}

/// The words the check compares the sound against: the engine's projection, but a stress mark the engine would read as an
/// acute is dropped instead of written as one — recognition never hears it, whatever language the block names.
fn checked_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str, stress: bool) -> Result<String, String> {
    let entries = dictionary(p, project);
    prepare_with(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), project.voice_of(b).as_deref(), &entries, stress), stx::check_adapter(project.engine_of(b)))
        .map(|prepared| prepared.engine_text)
        .map_err(|e| t!("stress-failed", detail = e))
}

/// A take voiced from a text that has changed since is stale: its key is not the block's current one.
fn stale(take: &Take, current_key: &str) -> bool {
    take.key != current_key
}

/// The takes the check judges: a stale take keeps the verdict it got. Its old sound judged against the new text would
/// fail the block after every text edit, and voicing the block anew is the mending.
fn judged_takes<'a>(b: &'a Block, takes: &'a [u32], current_key: &'a str) -> impl Iterator<Item = &'a Take> + 'a {
    takes.iter().filter_map(move |n| b.takes.iter().find(|t| t.n == *n)).filter(move |t| !stale(t, current_key))
}

/// `recognise` checks the text by recognition whatever the project's settings say.
pub(crate) fn check_takes(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, recognise: bool, progress: &dyn Fn(Value)) -> Result<Vec<String>, String> {
    crate::jobs::check_cancelled()?;
    tts_host::make_room(&p.models_root);
    let project_at_check = crate::speech::load(&p.workspace, pid)?;
    let settings = project_at_check.settings.clone();
    let asr_on = recognise || settings.qc.asr_check || settings.qc.takes > 1;
    let sim_on = settings.qc.similarity;
    let want = settings.qc.heuristics.clone();
    crate::app::ensure_job_components(&p.repo_root, &p.models_root, sim_on, false, &|ev| progress(ev))?;
    if asr_on {
        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
        let vad = crate::engines::vad::missing(&p.models_root);
        crate::app::ensure_components(&p.repo_root, &vad.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?;
    }
    // a kept recording is its own reference: a check of only recordings must not load the similarity model, whose
    // absence would otherwise abort the recording's mandatory check
    let needs_similarity = sim_on
        && {
            made.iter().any(|(id, takes)| {
                project_at_check.blocks().find(|b| &b.id == id).is_some_and(|b| b.takes.iter().filter(|t| takes.contains(&t.n)).any(|t| t.source != "own"))
            })
        };
    let mut embedder = if needs_similarity {
        Some(dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let threshold = dub_faces::voice_cos_threshold() as f64;
    // every new take recognised up front, a language's takes in one batch, instead of one after another below
    let mut heard_all = if asr_on {
        let project = crate::speech::load(&p.workspace, pid)?;
        let mut files = Vec::new();
        for (id, takes) in made {
            let Some(b) = project.blocks().find(|b| &b.id == id) else { continue };
            for take in b.takes.iter().filter(|t| takes.contains(&t.n)) {
                files.push((takes_dir(p, pid).join(&take.file), take_language(&project, b), b.id.clone()));
            }
        }
        crate::jobs::check_cancelled()?;
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("render-qc-start", count = files.len() as i64) }));
        crate::app::recognition::transcribe_many(&p.repo_root, &p.models_root, &files)?
    } else {
        Default::default()
    };
    let mut refs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
    // A take voiced from a text that has since changed is stale, not broken: judging its sound against the new text would
    // mark the block failed after every text edit. Its verdict stays as it was, and voicing the block anew is the mending.
    let current_keys = {
        let project = crate::speech::load(&p.workspace, pid)?;
        keys(p, &project)
    };
    let mut failed = Vec::new();
    for (i, (id, takes)) in made.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("speech-qc-block", n = (i + 1) as i64, total = made.len() as i64), "pct": (i * 100 / made.len().max(1)) as i64 }));
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some(b) = project.blocks().find(|b| &b.id == id).cloned() else { continue };
        let lang = take_language(&project, &b);
        let strictness = project.settings.qc.strictness.clone();
        let voice = project.voice_of(&b).filter(|v| preset_of(project.engine_of(&b), Some(v)).is_none());
        let norm = voice_norm(&project, project.voice_of(&b).as_deref());
        let reference = match (&mut embedder, voice.as_deref()) {
            (Some(emb), Some(v)) => match refs.get(v) {
                Some(e) => Some(e.clone()),
                None => {
                    let audio = crate::voices::audio_path(&p.voices_dir, v).ok_or_else(|| t!("voice-missing", name = v.to_string()))?;
                    let e = voice_embedding(emb, &audio)?;
                    refs.insert(v.to_string(), e.clone());
                    Some(e)
                }
            },
            _ => None,
        };
        let mut checks: Vec<(u32, crate::audio::qc::Check)> = Vec::new();
        let current_key = current_keys.get(id).map(String::as_str).unwrap_or_default();
        for take in judged_takes(&b, takes, current_key) {
            let file = takes_dir(p, pid).join(&take.file);
            // The sound is measured before the recognition verdict, so the tail is judged by where the sound ends and
            // not by where the engine file ends; the flags themselves are applied after the check.
            let sound = if measures_sound(&want, asr_on) {
                let spoken = engine_text_of(p, &project, &b, &take.text)?;
                let flags = sound_flags(take, &spoken, &lang, asked_pace(&project, &b), &file, &want, norm)?;
                Some((spoken, flags))
            } else {
                None
            };
            let mut check = if asr_on {
                let heard = heard_all.remove(&file).ok_or_else(|| format!("{}: not recognised", file.display()))??;
                let expected = engine_text_of(p, &project, &b, &b.text)?;
                let (expected, heard_said) = crate::audio::qc::said_alike(&expected, &heard.text, &crate::text::prep::block_lang(&b.text, &lang))?;
                let mut c = crate::audio::qc::check(&expected, &heard_said, &strictness, &lang);
                c.heard = heard.text.clone();
                c.issues = crate::audio::qc::timing_issues(&heard.words, used_sound_end(take, sound.as_ref().map(|(_, (f, _))| f)), stx::written_pause(&b.text).max_s);
                if crate::audio::qc::repeated(&crate::audio::qc::normalize_in(&expected, &lang), &crate::audio::qc::normalize_in(&heard_said, &lang)) {
                    c.issues.push("repeat".to_string());
                }
                if non_speech(p, &file)? {
                    c.issues.push("noise".to_string());
                }
                c.timed = heard.words.iter().map(|w| (w.word.clone(), (w.start * 1000.0).round() / 1000.0, (w.end * 1000.0).round() / 1000.0)).collect();
                c
            } else {
                crate::audio::qc::Check { passed: true, ..Default::default() }
            };
            if let Some((spoken, (features, raised))) = sound {
                check.speech_secs = Some(features.trimmed_s);
                check.syllables = Some(crate::audio::flags::syllables(&spoken));
                check.lufs = features.lufs;
                let mut suspects = Vec::new();
                for flag in raised {
                    match crate::audio::flags::role(&flag) {
                        crate::audio::flags::Role::Defect => check.issues.push(flag),
                        crate::audio::flags::Role::Note => check.notes.push(flag),
                        crate::audio::flags::Role::Suspect => suspects.push(flag),
                    }
                }
                if !suspects.is_empty() {
                    // a suspect is recognised by the pair, as in Game Dub: the studio's model and the other one when it is here
                    let first = if asr_on {
                        check.heard.clone()
                    } else {
                        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
                        let heard = crate::app::recognition::transcribe(&p.repo_root, &p.models_root, &file, &lang, &b.id)?;
                        check.timed = heard.words.iter().map(|w| (w.word.clone(), (w.start * 1000.0).round() / 1000.0, (w.end * 1000.0).round() / 1000.0)).collect();
                        check.heard = heard.text.clone();
                        heard.text
                    };
                    let second = crate::app::recognition::second_opinion(&p.repo_root, &p.models_root, &file, &lang)?.map(|h| h.text);
                    // numbers are written alike on both sides before the texts are compared: a recogniser writes
                    // «18.30» and «150» where the take's text says them in words, and that is not mush
                    let said_lang = crate::text::prep::block_lang(&b.text, &lang);
                    let written = engine_text_of(p, &project, &b, &take.text)?;
                    let text_said = crate::audio::qc::said_alike(&written, "", &said_lang)?.0;
                    let heard_said: Vec<String> = std::iter::once(first.as_str())
                        .chain(second.as_deref())
                        .map(|h| crate::audio::qc::said_alike(&written, h, &said_lang).map(|pair| pair.1))
                        .collect::<Result<_, _>>()?;
                    let heard: Vec<&str> = heard_said.iter().map(String::as_str).collect();
                    match crate::audio::flags::verdict(&text_said, &heard) {
                        Some("listen") => check.notes.push("listen".to_string()),
                        Some(v) => check.issues.push(v.to_string()),
                        None => check.notes.extend(suspects),
                    }
                }
            }
            if take.source != "own" {
                if let (Some(emb), Some(r)) = (&mut embedder, &reference) {
                    let e = voice_embedding(emb, &file)?;
                    let cos: f64 = e.iter().zip(r).map(|(a, b)| (*a as f64) * (*b as f64)).sum();
                    check.similarity = Some(cos);
                    check.similar = Some(cos >= threshold);
                }
            }
            checks.push((take.n, check));
        }
        let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, -c.similarity.unwrap_or(0.0));
        let bad = crate::speech::edit(&p.workspace, pid, |fresh| {
            let block = fresh.block_mut(id)?;
            for (n, c) in &checks {
                if let Some(t) = block.takes.iter_mut().find(|t| t.n == *n) {
                    t.qc = marked(Some(c.clone()), &t.flawed);
                }
            }
            let best = checks.iter().min_by(|a, b| rank(&a.1).partial_cmp(&rank(&b.1)).unwrap_or(std::cmp::Ordering::Equal))?;
            if block.pinned.is_none() {
                block.active = Some(best.0);
            }
            Some(!best.1.ok())
        })?;
        if bad == Some(true) {
            failed.push(id.clone());
        }
    }
    Ok(failed)
}

/// Задача озвучки проекта: свой запрос, затем всё, что встало в очередь, пока она шла.
pub fn synth(p: &SpeechPaths, pid: &str, scope: &Scope, progress: &dyn Fn(Value)) -> Result<Value, String> {
    if let Ok(mut q) = QUEUE.lock() {
        q.insert(pid.to_string(), Some(Vec::new()));
    }
    let mut current = scope.clone();
    let mut total = json!({ "done": 0, "failed": [], "skipped": 0, "qc_failed": [] });
    let result = loop {
        match synth_scope(p, pid, &current, progress) {
            Ok(v) => {
                total["done"] = json!(total["done"].as_u64().unwrap_or(0) + v["done"].as_u64().unwrap_or(0));
                total["skipped"] = json!(total["skipped"].as_u64().unwrap_or(0) + v["skipped"].as_u64().unwrap_or(0));
                for k in ["failed", "qc_failed"] {
                    if let (Some(all), Some(more)) = (total[k].as_array().cloned(), v[k].as_array()) {
                        total[k] = json!(all.into_iter().chain(more.iter().cloned()).collect::<Vec<_>>());
                    }
                }
            }
            Err(e) => break Err(e),
        }
        let next = QUEUE.lock().ok().and_then(|mut q| {
            let slot = q.get_mut(pid)?;
            let list = slot.as_mut()?;
            if list.is_empty() {
                *slot = None;
                None
            } else {
                Some(list.remove(0))
            }
        });
        match next {
            Some(item) => current = item.scope,
            None => break Ok(total.clone()),
        }
    };
    if let Ok(mut q) = QUEUE.lock() {
        q.remove(pid);
    }
    result
}

/// The blocks `scope` voices, in order.
pub(crate) fn wanted(project: &SpeechProject, scope: &Scope) -> Vec<String> {
    let order: Vec<String> = project.blocks().map(|b| b.id.clone()).collect();
    let start = scope.from.as_ref().and_then(|f| order.iter().position(|id| id == f)).unwrap_or(0);
    order[start..].iter().filter(|id| scope.ids.as_ref().is_none_or(|ids| ids.contains(id))).cloned().collect()
}

/// Why the `wanted` blocks cannot be voiced for want of a voice: those whose engine speaks only a library voice and
/// who have none, by number and text; and what to do when the library has no voice to give them. None when every one
/// has a voice.
pub(crate) fn no_voice(p: &SpeechPaths, project: &SpeechProject, wanted: &[String]) -> Option<String> {
    let silent: Vec<String> = project
        .blocks()
        .enumerate()
        .filter(|(_, b)| wanted.contains(&b.id) && !b.hidden && !sp::says_nothing(&b.text) && project.voice_of(b).is_none())
        .filter(|(_, b)| crate::engines::get(project.engine_of(b)).is_some_and(|e| e.needs_voice))
        .map(|(n, b)| format!("{} «{}»", n + 1, sp::visible_snippet(&b.text)))
        .collect();
    if silent.is_empty() {
        return None;
    }
    let mut blocks = silent.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
    if silent.len() > 10 {
        blocks.push_str(", …");
    }
    let library = crate::voices::list(&p.voices_dir).0;
    Some(if library.iter().any(|v| v.card.kind != "preset") { t!("speech-no-voice-blocks", blocks = blocks) } else { t!("speech-no-voice-library-empty", blocks = blocks) })
}

/// Why the engines of the `wanted` blocks cannot voice them here, told before voicing starts: a cloud engine without
/// its key or model, a local engine not downloaded, or the card chosen for it that it cannot run on. The code says what
/// it is (`no_key`, `no_model`, `model_missing`, `no_device`), the window opening the settings where it is mended (the
/// project's own for its cloud model). None when they
/// all can.
pub(crate) fn not_ready(p: &SpeechPaths, project: &SpeechProject, wanted: &[String]) -> Option<(&'static str, String)> {
    let mut engines: Vec<&str> = Vec::new();
    for b in project.blocks().filter(|b| wanted.contains(&b.id) && !b.hidden && !sp::says_nothing(&b.text)) {
        if !engines.contains(&project.engine_of(b)) {
            engines.push(project.engine_of(b));
        }
    }
    let window = crate::engines::for_window(&p.models_root);
    for id in engines {
        match id {
            "google" if crate::platform::credentials::google_api_key().is_none() => return Some(("no_key", t!("cloud-no-key", provider = "Google"))),
            "openrouter" if crate::engines::models::openrouter_key().is_none() => return Some(("no_key", t!("cloud-tts-no-key"))),
            "fal" | "runware" => {
                let provider = if id == "fal" { vs_providers::Provider::Fal } else { vs_providers::Provider::Runware };
                if crate::platform::credentials::provider_key(provider).is_none() {
                    return Some(("no_key", t!("cloud-no-key", provider = provider.as_str())));
                }
                if project.settings.cloud_model.trim().is_empty() {
                    return Some(("no_model", t!("cloud-no-model", provider = provider.as_str())));
                }
            }
            _ => {}
        }
        if let Some(why) = window.iter().find(|e| e.id == id).and_then(|e| e.unavailable.clone()) {
            return Some(("model_missing", why));
        }
        if ["higgs", crate::engines::supertonic::ENGINE, crate::engines::audio8::ENGINE].contains(&id) {
            if let Err(e) = crate::engines::acpp::build_for(crate::engines::models::server_choice(&p.models_root, "tts_backend")) {
                return Some(("no_device", e));
            }
        }
    }
    None
}

fn synth_scope(p: &SpeechPaths, pid: &str, scope: &Scope, progress: &dyn Fn(Value)) -> Result<Value, String> {
    crate::jobs::check_cancelled()?;
    REPEAT_SEED.with(|s| s.set(scope.seed));
    let project = crate::speech::load(&p.workspace, pid)?;
    let qc = project.settings.qc.clone();
    let random_seed = project.settings.params.seed_mode != "fixed";
    let wanted = wanted(&project, scope);
    let mut used: Vec<&str> = vec![project.settings.engine.as_str()];
    for b in project.blocks().filter(|b| wanted.contains(&b.id)) {
        if !used.contains(&project.engine_of(b)) {
            used.push(project.engine_of(b));
        }
    }
    for id in &used {
        crate::engines::get(id).ok_or_else(|| t!("speech-engine-unknown", engine = id.to_string()))?;
    }
    for b in project.blocks().filter(|b| wanted.contains(&b.id)) {
        let engine = crate::engines::get(project.engine_of(b)).ok_or_else(|| t!("speech-engine-unknown", engine = project.engine_of(b).to_string()))?;
        if !crate::engines::supports(&engine, project.lang_of(b)) {
            return Err(t!("speech-lang-unsupported", lang = project.lang_of(b).to_uppercase(), engine = engine.name.to_string()));
        }
    }
    // one error naming every block that cannot be voiced, before any model loads
    if let Some(e) = no_voice(p, &project, &wanted) {
        return Err(e);
    }
    let library = crate::voices::list(&p.voices_dir).0;
    let unknown: Vec<String> = project
        .blocks()
        .enumerate()
        .filter(|(_, b)| wanted.contains(&b.id) && !b.hidden)
        .filter_map(|(n, b)| {
            let engine = crate::engines::get(project.engine_of(b))?;
            let voice = project.voice_of(b)?;
            let missing = engine.clone != "none" && !engine.presets.iter().any(|x| x.id == voice) && !library.iter().any(|x| x.name == voice);
            missing.then(|| format!("{} «{}» ({voice})", n + 1, sp::visible_snippet(&b.text)))
        })
        .collect();
    if !unknown.is_empty() {
        let mut blocks = unknown.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
        if unknown.len() > 10 {
            blocks.push_str(", …");
        }
        return Err(t!("speech-unknown-voice-blocks", blocks = blocks));
    }
    // a library voice without its reference text is heard once here, before the takes' keys are made of that text
    let mut heard: Vec<String> = Vec::new();
    for b in project.blocks().filter(|b| wanted.contains(&b.id) && !b.hidden && b.own_ref.as_ref().is_none_or(|r| r.file.is_empty())) {
        let Some(voice) = project.voice_of(b) else { continue };
        let clones = crate::engines::get(project.engine_of(b)).is_some_and(|e| e.clone != "none" && !e.presets.iter().any(|x| x.id == voice));
        let untold = crate::voices::read_transcript(&p.voices_dir, &voice).is_none_or(|t| t.trim().is_empty());
        if clones && untold && !heard.contains(&voice) && library.iter().any(|x| x.name == voice) {
            let vp = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
            crate::voices::transcribe_in(&vp, &voice, project.lang_of(b), progress)?;
            heard.push(voice);
        }
    }
    // the build of the voicing device the local engines run on, once their models are here
    let mut builds: Vec<&str> = Vec::new();
    let higgs = used.contains(&"higgs") && crate::engines::acpp::higgs_gguf(&p.models_root).is_file();
    let supertonic = used.contains(&crate::engines::supertonic::ENGINE) && crate::engines::supertonic::installed(&p.models_root);
    let audio8 = used.contains(&crate::engines::audio8::ENGINE) && crate::engines::audio8::installed(&p.models_root);
    if higgs || supertonic || audio8 {
        let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(&p.models_root, "tts_backend"))?;
        builds.push(crate::engines::acpp::component(build));
        builds.extend(crate::engines::acpp::runtime_component(build));
    }
    if used.iter().any(|e| crate::engines::qwen_tts::is_engine(e)) && crate::engines::qwen_tts::dir(&p.models_root).join(crate::engines::qwen_tts::CODEC).is_file() {
        builds.extend(crate::engines::qwen_tts::build_components(&p.models_root)?);
    }
    if !builds.is_empty() {
        crate::app::ensure_components(&p.repo_root, &builds, &|ev| progress(ev))?;
    }
    if wanted.iter().any(|id| project.blocks().any(|b| &b.id == id && sp::stress_applies(&project, b, &b.text))) {
        crate::app::ensure_components(&p.repo_root, &[crate::engines::stress::COMPONENT, "onnxruntime"], &|ev| progress(ev))?;
    }
    if project.blocks().any(|b| wanted.contains(&b.id) && project.engine_of(b) == "google") {
        google_prefetch(p, pid, &wanted, scope.force, qc.takes, progress)?;
    }
    let checking = qc.asr_check || qc.takes > 1 || qc.similarity || !qc.heuristics.is_empty();
    let (mut done, mut failed, mut skipped) = (0usize, Vec::new(), 0usize);
    let mut made: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let total = wanted.len();
    for (i, id) in wanted.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some(b) = project.blocks().find(|b| &b.id == id).cloned() else { continue };
        let key = keys(p, &project).remove(id).unwrap_or_default();
        let state = sp::status(&b, &key);
        let approved = b.review == "approved" && scope.ids.as_ref().is_none_or(|ids| !ids.contains(id));
        if state == "skipped" || (!scope.force && state == "ready") || (approved && state == "ready") {
            skipped += 1;
            continue;
        }
        progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("speech-synth-block", n = (i + 1) as i64, total = total as i64, text = sp::visible_snippet(&b.text)), "pct": (i * 100 / total.max(1)) as i64 }));
        match voice_block(p, pid, id, qc.takes, if qc.takes > 1 { "multitake" } else { "synth" }, progress) {
            Ok(ns) => {
                done += 1;
                made.insert(id.clone(), ns);
            }
            Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED => return Err(e),
            Err(e) => failed.push(json!({ "block": id, "error": e })),
        }
    }
    crate::jobs::check_cancelled()?;
    if let Err(e) = report_speed(p, pid, &made) {
        tracing::warn!("hub: the voicing speed of project {pid} was not reported: {e}");
    }
    let mut qc_failed = Vec::new();
    if checking && !made.is_empty() {
        qc_failed = check_takes(p, pid, &made, false, progress)?;
        if random_seed && !qc_failed.is_empty() {
            let mut again: BTreeMap<String, Vec<u32>> = BTreeMap::new();
            for id in &qc_failed {
                match voice_block(p, pid, id, 1, "retry", progress) {
                    Ok(ns) => { again.insert(id.clone(), ns); }
                    Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED => return Err(e),
                    Err(e) => tracing::warn!("voicing retry for block {id} failed: {e}"),
                }
            }
            if !again.is_empty() {
                qc_failed = check_takes(p, pid, &again, false, progress)?;
            }
        }
        mark_checked(p, pid, &qc_failed, &qc_failed)?;
    }
    crate::jobs::check_cancelled()?;
    if done == 0 && !failed.is_empty() {
        return Err(t!("speech-synth-all-failed", error = failed[0]["error"].as_str().unwrap_or("").to_string()));
    }
    Ok(json!({ "done": done, "failed": failed, "skipped": skipped, "qc_failed": qc_failed }))
}

/// The speed of the card the voicing ran on: the seconds of speech the local engines made in this job and the seconds
/// they took, the job queue running one job at a time. Cloud engines run on no card of this computer.
fn report_speed(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>) -> Result<(), String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let (mut media, mut work) = (0.0f64, 0.0f64);
    for b in project.blocks().filter(|b| made.contains_key(&b.id) && !crate::engines::is_cloud(project.engine_of(b))) {
        for take in b.takes.iter().filter(|t| made[&b.id].contains(&t.n)) {
            media += take.duration;
            work += take.synth_secs;
        }
    }
    if media > 0.0 && work > 0.0 {
        crate::app::hub_worked(crate::jobs::JobKind::Synth.as_str(), media, std::time::Duration::from_secs_f64(work));
    }
    Ok(())
}

/// Пауза между главами при сборке одним файлом (граница раздела у tts-audiobook-tool — 2–2,5 с).
const CHAPTER_PAUSE_MS: i64 = 2_000;
/// MP3 at a constant 192 kbps: ACX's rate, and plenty for speech.
const MP3_KBPS: u32 = 192;

/// Запас под сжатие: кодеки с потерями поднимают пики между отсчётами, поэтому для них потолок ниже на 1 дБ (AES TD1004).
const LOSSY_HEADROOM_DB: f64 = 1.0;

/// Потолок пиков перед кодированием в `format`.
pub fn peak_for(format: &str, tp: f64) -> f64 {
    if matches!(format, "wav" | "flac") { tp } else { tp - LOSSY_HEADROOM_DB }
}

/// Пресет громкости: интегральная громкость и потолок пиков; ACX — средний уровень −20 (RMS-цель ACX −23…−18), пики −3.
pub fn loudness(preset: &str) -> Option<(f64, f64, f64)> {
    match preset {
        "video" => Some((-14.0, -1.0, 11.0)),
        "podcast" => Some((-16.0, -1.0, 11.0)),
        "acx" => Some((-20.0, -3.0, 11.0)),
        _ => None,
    }
}

/// Где блок встаёт в склейке: после предыдущего через паузу (паузу после предыдущего блока, иначе по смене спикера или
/// того же; не короче паузы главы; отрицательная — перебивание), а в режиме таймкодов — на время реплики. Один расчёт
/// для экспорта и шкалы окна.
pub(crate) struct Placer<'a> {
    project: &'a SpeechProject,
    chapter_of: std::collections::HashMap<&'a str, usize>,
    sr: u32,
    cursor: i64,
    prev: Option<(&'a str, Option<usize>, Option<i64>)>,
}

impl<'a> Placer<'a> {
    pub fn new(project: &'a SpeechProject, sr: u32) -> Self {
        let chapter_of = project.chapters.iter().enumerate().flat_map(|(ci, c)| c.blocks.iter().map(move |b| (b.id.as_str(), ci))).collect();
        Placer { project, chapter_of, sr, cursor: 0, prev: None }
    }

    /// Начало блока длиной `len` сэмплов; `lead` — на сколько секунд дубль начат раньше реплики при подгонке.
    pub fn place(&mut self, b: &'a Block, lead: f64, len: usize) -> usize {
        let s = &self.project.settings;
        let chapter = self.chapter_of.get(b.id.as_str()).copied();
        if let Some((speaker, prev_chapter, after)) = self.prev {
            let ms = after.unwrap_or(if speaker == b.speaker { s.pause_same_ms } else { s.pause_switch_ms });
            let ms = if prev_chapter != chapter { ms.max(CHAPTER_PAUSE_MS) } else { ms };
            self.cursor = (self.cursor + self.sr as i64 * ms / 1000).max(0);
        }
        let at = match (s.timeline, b.start) {
            (true, Some(start)) => ((start - lead).max(0.0) * self.sr as f64) as usize,
            _ => self.cursor as usize,
        };
        self.cursor = self.cursor.max((at + len) as i64);
        self.prev = Some((b.speaker.as_str(), chapter, b.pause_ms));
        at
    }
}

/// The SHA-256 of every file a build made, in the `sha256sum` format (`<hash>  <name>`), so whoever receives the
/// files checks them with `sha256sum -c`.
fn sha256_manifest(dir: &Path, files: &[String]) -> Result<String, String> {
    let mut out = String::new();
    for name in files {
        let path = dir.join(name);
        let hash = crate::setup::sha256_file(&path, &|| false).map_err(|e| format!("{}: {e}", path.display()))?.ok_or_else(|| format!("{}: hashing stopped", path.display()))?;
        out.push_str(&format!("{hash}  {name}\n"));
    }
    Ok(out)
}

/// The lines of an exported file as a table (RFC 4180, UTF-8 with a BOM so spreadsheets read any script): where each
/// line sounds in the file, its chapter, speaker and text, and the take, engine and voice it was voiced with. `from`
/// is where the file starts in the whole export, for a part.
fn lines_csv(rows: &[(&(f64, f64, String, String), &(f64, Value))], chapters: &[(f64, f64, String)], from: f64) -> Result<Vec<u8>, String> {
    let clock = |s: f64| {
        let ms = (s.max(0.0) * 1000.0).round() as u64;
        format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    let mut out = csv::Writer::from_writer(b"\xEF\xBB\xBF".to_vec());
    let fail = |e: csv::Error| e.to_string();
    out.write_record(["n", "start", "end", "chapter", "speaker", "text", "take", "engine", "voice", "block"]).map_err(fail)?;
    for (k, ((start, end, speaker, text), (_, made))) in rows.iter().enumerate() {
        let chapter = chapters.iter().rev().find(|c| c.0 <= *start + 1e-6).map(|c| c.2.as_str()).unwrap_or_default();
        let field = |key: &str| made[key].as_str().map(str::to_string).or_else(|| made[key].as_u64().map(|n| n.to_string())).unwrap_or_default();
        out.write_record([(k + 1).to_string(), clock(start - from), clock(end - from), chapter.to_string(), speaker.clone(), text.clone(), field("take"), field("engine"), field("voice"), field("block")]).map_err(fail)?;
    }
    out.into_inner().map_err(|e| e.to_string())
}

/// The gain the loudness step put on each sample of the mix (level and limiter alike), for the speakers' tracks: where
/// the mix was near silence (room tone may have been added there) the last gain carries on.
fn gain_envelope(before: &[f32], after: &[f32]) -> Vec<f32> {
    let mut last = 1.0f32;
    before
        .iter()
        .enumerate()
        .map(|(n, b)| {
            if b.abs() > 1e-4 {
                if let Some(a) = after.get(n) {
                    last = (a / b).clamp(0.0, 100.0);
                }
            }
            last
        })
        .collect()
}

/// Перебивание обрывает предыдущую реплику: её звук после `cut` уходит из склейки за 30 мс; перебивание, что начато
/// раньше самой реплики, её не трогает.
fn cut_tail(mix: &mut [f32], prev_at: usize, prev: &[f32], cut: usize) {
    if cut <= prev_at {
        return;
    }
    let fade = (SR as usize * 30 / 1000).max(1);
    for (k, s) in prev.iter().enumerate().skip(cut.saturating_sub(prev_at)) {
        let into = prev_at + k - cut;
        let keep = if into < fade { 1.0 - into as f32 / fade as f32 } else { 0.0 };
        if let Some(m) = mix.get_mut(prev_at + k) {
            *m -= s * (1.0 - keep);
        }
    }
}

/// Шкала проекта для окна: каждый блок, что войдёт в экспорт, с началом и концом в секундах (по дублю или, пока его
/// нет, по оценке длины текста) и перекрытием с тем из прежних, что звучит дольше всех; перебивание, что обрывает
/// предыдущую реплику, укорачивает её.
#[cfg(test)]
fn timeline(project: &SpeechProject) -> Vec<Value> {
    timeline_with(project, None)
}

/// The same, with the takes' audio at hand: a take made before `tidy_pauses` is measured as the pause-preserving export
/// will trim it, instead of estimating the written pauses of the text, so the window and the export agree exactly. A take
/// the measurement needs but cannot read is an error, not a silent estimate: the window shows why its timeline changed.
pub fn timeline_for(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Result<Vec<Value>, String> {
    let mut measured = BTreeMap::new();
    if project.settings.tidy_pauses {
        for b in project.blocks().filter(|b| !b.hidden && !sp::says_nothing(&b.text)) {
            let Some(take) = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)) else { continue };
            if take.cut.is_some() || take.tidy_pauses.is_some() || take.tidy.is_none() || !crate::text::markup::has_explicit_pause(&b.text) {
                continue;
            }
            let path = takes_dir(p, pid).join(&take.file);
            measured.insert(b.id.clone(), legacy_take_secs(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(timeline_with(project, Some(&measured)))
}

/// The audio a take's length was measured from: its file and the metadata that change when the file is rewritten.
#[derive(Clone, PartialEq, Eq, Hash)]
struct TakeAudio {
    path: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

fn take_audio(path: &Path) -> Result<TakeAudio, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    Ok(TakeAudio { path: path.to_path_buf(), len: meta.len(), modified: meta.modified().ok() })
}

/// The lengths measured for legacy takes during this server's run: the timeline is asked for on every edit, and a take
/// is decoded through FFmpeg to be measured, so an unchanged audio is measured once. A take that cannot be measured is
/// an error, never a length kept here.
fn measured_legacy_takes() -> &'static std::sync::Mutex<std::collections::HashMap<TakeAudio, f64>> {
    static MEASURED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<TakeAudio, f64>>> =
        std::sync::OnceLock::new();
    MEASURED.get_or_init(Default::default)
}

/// The length the pause-preserving export gives the take in `path`, from the measurement kept for its audio if it has
/// one.
fn legacy_take_secs(path: &Path) -> Result<f64, String> {
    let audio = take_audio(path)?;
    if let Some(secs) = measured_legacy_takes().lock().unwrap_or_else(|p| p.into_inner()).get(&audio).copied() {
        return Ok(secs);
    }
    let secs = pause_preserving_take_secs(path)?;
    measured_legacy_takes().lock().unwrap_or_else(|p| p.into_inner()).insert(audio, secs);
    Ok(secs)
}

/// The length the pause-preserving export gives a take. Takes are stored as FLAC, which `read_mono_f32` cannot read,
/// so the take is decoded to a WAV first, as the export does, and measured on the decoded samples.
fn pause_preserving_take_secs(path: &Path) -> Result<f64, String> {
    let dir = tempfile::Builder::new().prefix("timeline-").tempdir().map_err(|e| e.to_string())?;
    let wav = dir.path().join("take.wav");
    crate::audio::media::extract_audio(path, &wav, SR, 1)?;
    let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    Ok(crate::audio::trim::tidy_keeping_pauses(&samples, sr).samples.len() as f64 / sr as f64)
}

fn timeline_with(project: &SpeechProject, measured: Option<&BTreeMap<String, f64>>) -> Vec<Value> {
    const RATE: u32 = 1000;
    let mut placer = Placer::new(project, RATE);
    let mut furthest: Option<(&str, f64)> = None;
    let mut rows: Vec<Value> = Vec::new();
    for b in project.blocks().filter(|b| !b.hidden && !sp::says_nothing(&b.text)) {
        let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
        let lang = match project.lang_of(b) { "auto" => if crate::engines::stress::is_russian(&b.text, "auto") { "ru" } else { "en" }, own => own };
        let secs = take.map(|t| match t.cut {
            Some([a, z]) => z - a,
            None if project.settings.tidy_pauses => t.tidy_pauses.unwrap_or_else(|| {
                // An old take stored only the plain tidy length, which shortens a pause over 1.2 s to 0.6 s while the
                // export with written pauses keeps it as recorded: put back only what the text asked for beyond that.
                // A repaired take has no tidy of its own and its raw duration already carries the whole pause.
                let Some(tidy) = t.tidy else { return t.duration };
                if let Some(measured) = measured {
                    // export keeps the written pauses only when the text asks for one; otherwise it uses the plain tidy
                    if !crate::text::markup::has_explicit_pause(&b.text) {
                        return tidy;
                    }
                    if let Some(secs) = measured.get(&b.id) {
                        return *secs;
                    }
                }
                // The written pause is in the unfitted timeline: the take was fitted to its cue, and a fitted pause is the
                // written one divided by the speed the whole waveform was played at, both for the 1.2 s threshold and for
                // the amount the tidy removed down to 0.6 s.
                let pace = if t.fit_stretch.is_finite() && t.fit_stretch > 0.0 { t.fit_stretch } else { 1.0 };
                // Only an interior pause is shortened by the tidy; a leading or trailing one is edge silence, which both
                // trimmers cut to the edge margin alike, so it must not be put back.
                let pieces = stx::pieces(&b.text);
                let first = pieces.iter().position(|piece| matches!(piece, Piece::Say(_)));
                let last = pieces.iter().rposition(|piece| matches!(piece, Piece::Say(_)));
                let written: f64 = pieces
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| first.is_some_and(|f| *i > f) && last.is_some_and(|l| *i < l))
                    .filter_map(|(_, piece)| match piece {
                        Piece::Pause(ms) => {
                            let secs = *ms as f64 / 1000.0 / pace;
                            (secs > 1.2).then_some(secs - 0.6)
                        }
                        _ => None,
                    })
                    .sum();
                tidy + written
            }),
            None => t.duration,
        }).unwrap_or_else(|| dub_core::fit::estimate(&crate::speech::text::visible(&b.text), dub_core::fit::table_cps(lang)));
        let start = placer.place(b, take.map(|t| t.fit_lead).unwrap_or(0.0), (secs * RATE as f64) as usize) as f64 / RATE as f64;
        let end = start + secs;
        let overlap = furthest.filter(|(_, prev_end)| *prev_end > start + 1e-3).map(|(id, prev_end)| json!({ "with": id, "secs": round3(prev_end - start) }));
        if let (true, Some(last)) = (b.cut_previous && overlap.is_some(), rows.last_mut()) {
            last["end"] = json!(round3(start));
        }
        let prev = rows.last().and_then(|r| r["block"].as_str().map(str::to_string));
        rows.push(json!({
            "block": b.id, "speaker": b.speaker, "start": round3(start), "end": round3(end), "voiced": take.is_some(), "overlap": overlap, "cut_previous": b.cut_previous,
            "prev": prev, "take": take.map(|t| t.file.clone()), "take_secs": take.map(|t| t.duration), "cut": take.and_then(|t| t.cut), "mix": b.mix,
        }));
        if b.cut_previous || furthest.is_none_or(|(_, e)| end >= e) {
            furthest = Some((b.id.as_str(), end));
        }
    }
    rows
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Что мешает экспорту: блоки без звука, устаревшие, упавшие, со стёртым или изменённым после записи файлом дубля, не
/// влезшие в реплику даже с ускорением (`duration` — единственное, что пользователь может разрешить). Пусто — можно.
pub fn export_check(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Vec<Value> {
    let keys = keys(p, project);
    project
        .blocks()
        .filter_map(|b| {
            let key = keys.get(&b.id).cloned().unwrap_or_default();
            match sp::status(b, &key) {
                "skipped" => None,
                "ready" => {
                    let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
                    let size = take.and_then(|t| std::fs::metadata(takes_dir(p, pid).join(&t.file)).ok()).filter(|m| m.is_file()).map(|m| m.len());
                    let state = match (take, size) {
                        (_, None) => "missing",
                        (Some(t), Some(len)) if t.bytes > 0 && t.bytes != len => "modified",
                        (Some(t), _) if t.fit_over => "duration",
                        _ => return None,
                    };
                    Some(json!({ "block": b.id, "state": state }))
                }
                state => Some(json!({ "block": b.id, "state": state })),
            }
        })
        .collect()
}

/// Share of checked takes that passed for each colour of the project's light: green from the first, amber from the second.
pub const LIGHT_GREEN: f64 = 0.95;
pub const LIGHT_AMBER: f64 = 0.8;

/// How the voiced blocks sound by the check of their takes: how many passed, failed and are not checked by recognition,
/// the light of the project, and the takes that failed, the worst first, with what was expected and what was heard.
pub fn quality(p: &SpeechPaths, project: &SpeechProject) -> Value {
    let keys = keys(p, project);
    let (mut total, mut ready, mut passed) = (0usize, 0usize, 0usize);
    let mut failed: Vec<(usize, f64, Value)> = Vec::new();
    let mut unchecked: Vec<String> = Vec::new();
    for ch in &project.chapters {
        for b in &ch.blocks {
            let key = keys.get(&b.id).cloned().unwrap_or_default();
            let state = sp::status(b, &key);
            if state == "skipped" {
                continue;
            }
            total += 1;
            let Some(take) = voiced(b, state, &key) else { continue };
            ready += 1;
            // the person's ear outranks the check: a take they approved passes whatever it found
            if b.review == "approved" {
                passed += 1;
                continue;
            }
            match &take.qc {
                Some(c) if c.text_checked && c.ok() => passed += 1,
                // a defect the sound check found fails the take whether or not its words were checked
                Some(c) if !c.ok() => {
                    let item = json!({
                        "block": b.id, "chapter": ch.title, "speaker": b.speaker, "take": take.n,
                        "text": if take.text.is_empty() { &b.text } else { &take.text }, "heard": c.heard, "off": c.off, "text_checked": c.text_checked,
                        "wer": c.wer, "passed": c.passed, "issues": c.issues, "notes": c.notes, "similarity": c.similarity, "similar": c.similar,
                    });
                    failed.push((c.issues.len(), c.wer, item));
                }
                _ => unchecked.push(b.id.clone()),
            }
        }
    }
    failed.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(b.0.cmp(&a.0)));
    let checked = passed + failed.len();
    let light = match checked {
        0 => "none",
        _ if passed as f64 / checked as f64 >= LIGHT_GREEN => "green",
        _ if passed as f64 / checked as f64 >= LIGHT_AMBER => "amber",
        _ => "red",
    };
    json!({
        "total": total, "ready": ready, "checked": checked, "passed": passed, "failed": failed.len(),
        "unchecked": unchecked, "light": light, "green": LIGHT_GREEN, "amber": LIGHT_AMBER,
        "worst": failed.into_iter().map(|f| f.2).collect::<Vec<_>>(),
    })
}

/// The take a block sounds with: a ready block's, or that of one the check failed after its retries (the block then
/// stands as failed with the check's reason, its take still there).
fn voiced<'a>(b: &'a sp::Block, state: &str, key: &str) -> Option<&'a sp::Take> {
    let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n))?;
    match state {
        "ready" => Some(take),
        "failed" if take.key == key && take.qc.is_some() => Some(take),
        _ => None,
    }
}

/// A failed take of block `id` mended (`take_fix`): the sentences gone wrong voiced again alone and put in their place,
/// a tail or a gap cut, or the block voiced again whole when nothing can be mended in place. The new take is checked by
/// recognition and becomes the active one when it does better than the old.
pub fn fix_take(p: &SpeechPaths, pid: &str, id: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
    if !old.qc.as_ref().is_some_and(|c| c.text_checked) {
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![old.n])]), true, progress)?;
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.takes.iter().find(|t| t.n == old.n).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
    let qc = old.qc.clone().unwrap_or_default();
    if qc.ok() {
        mark_checked(p, pid, &[id.to_string()], &[])?;
        return Ok(json!({ "mode": "none", "take": old.n, "passed": true }));
    }
    let lang = crate::text::prep::block_lang(&b.text, project.lang_of(&b));
    let pauses = stx::written_pause(&b.text);
    // the check compared the engine's projection of each written sentence: a cue the adapter drops must not mark its
    // sentence damaged, and the sentence voiced again is the written one, prepared once by the synthesis
    let source: Vec<String> = crate::speech::text::sentences(&b.text).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    // planning only needs the words, not the stress marks a machine without RUAccent cannot make: a repair that only cuts
    // the take works without the model, and the sentences it does voice again are prepared by the synthesis itself
    let whole = checked_text_of(p, &project, &b, &b.text, false)?;
    let mut projected = Vec::with_capacity(source.len());
    for sentence in &source {
        projected.push(checked_text_of(p, &project, &b, sentence, false)?);
    }
    // the longest written pause excuses a gap inside the take, but only the pause written after the last words excuses a
    // tail: a pause between the sentences is no reason to keep the silence after the end
    let mut plan = crate::speech::take_fix::plan_projected(&b.text, &projected, &lang, &qc, old.duration, pauses.max_s, pauses.trailing_s);
    // the check judged the sound against the block's own projection: a sentence prepared alone may be given words the
    // block was not (a rule anchored to the block's start, a label only a line's start has), and voicing it alone would
    // say words the checked take never did — such a repair is the whole block voiced again. A plan that only cuts the
    // existing sound does not depend on those sentence words and is kept.
    if projection_mismatch_needs_whole(&projected, &whole, &plan.edits) {
        plan.whole = true;
        plan.edits.clear();
    }
    let n = if plan.whole || plan.edits.is_empty() {
        let made = voice_block(p, pid, id, 1, "patch", progress)?;
        *made.first().ok_or_else(|| t!("speech-fix-no-take"))?
    } else {
        let mut pieces = std::collections::BTreeMap::new();
        for e in &plan.edits {
            if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e {
                progress(json!({ "type": "progress", "stage": "speech_fix", "msg": t!("speech-fix-sentence", n = (*sentence + 1) as i64), "pct": 20 }));
                let mut one = b.clone();
                one.text = plan.sentences[*sentence].clone();
                let (samples, _, _) = synth_block(p, pid, &project, &one, old.n)?;
                let (mut piece, _) = crate::audio::trim::trim_edges(&samples, SR);
                // the written pause after the last words belongs to the take's text: replacing the last sentence through
                // the end of the take must keep it, or the recheck subtracts silence the spliced audio no longer carries
                if *sentence + 1 == plan.sentences.len() && pauses.trailing_s > 0.0 {
                    piece.extend(std::iter::repeat_n(0.0, (SR as f64 * pauses.trailing_s) as usize));
                }
                pieces.insert(*sentence, piece);
            }
        }
        let tmp = tempfile::Builder::new().prefix("fix-").tempdir().map_err(|e| e.to_string())?;
        let wav = tmp.path().join("take.wav");
        crate::audio::media::extract_audio(&takes_dir(p, pid).join(&old.file), &wav, SR, 1)?;
        let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
        let out = crate::speech::take_fix::splice(&x, sr, &plan.edits, &pieces);
        // the patch's sound carries the predecessor's inserted silence less what its cuts took away
        let surviving = surviving_inserted(&old, pauses, &plan.edits);
        crate::speech::edit(&p.workspace, pid, |fresh| -> Result<u32, String> {
            let key = keys(p, fresh).remove(id).unwrap_or_default();
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
            let file = format!("{id}-{n}.flac");
            let path = takes_dir(p, pid).join(&file);
            write_flac(&out, &path)?;
            let mut take = old.clone();
            take.n = n;
            take.file = file;
            take.duration = out.len() as f64 / sr as f64;
            take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
            take.key = key;
            take.source = "patch".into();
            take.created = sp::now();
            take.qc = None;
            take.cut = None;
            take.inserted_silence = Some(surviving);
            take.tidy = None;
            take.tidy_pauses = None;
            take.text = b.text.clone();
            block.takes.push(take);
            if block.pinned.is_none() {
                block.active = Some(n);
            }
            Ok(n)
        })??
    };
    let failed = check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![n])]), true, progress)?;
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, c.issues.len());
    let kept = crate::speech::edit(&p.workspace, pid, |fresh| {
        let block = fresh.block_mut(id)?;
        let new = block.takes.iter().find(|t| t.n == n).and_then(|t| t.qc.clone()).unwrap_or_default();
        if block.pinned.is_none() && rank(&new) > rank(&qc) {
            block.active = Some(old.n);
        }
        Some(block.active)
    })?;
    if let Some(kept) = kept {
        let still = if kept == Some(n) { failed.clone() } else { vec![id.to_string()] };
        mark_checked(p, pid, &[id.to_string()], &still)?;
        let mode = if plan.whole || plan.edits.is_empty() { "whole" } else { "patch" };
        let sentences: Vec<usize> = plan.edits.iter().filter_map(|e| if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e { Some(sentence + 1) } else { None }).collect();
        let cuts = plan.edits.iter().filter(|e| matches!(e, crate::speech::take_fix::Edit::Cut { .. })).count();
        return Ok(json!({ "mode": mode, "take": n, "active": kept, "passed": failed.is_empty(), "sentences": sentences, "cuts": cuts }));
    }
    Err(t!("speech-no-block", id = id.to_string()))
}

/// The block state the window measured the phrase range on: the chars name the selected words only while the block's
/// text and active take are still these. An agent that reads the block it passes the range for sends `None`.
#[derive(Clone, Debug)]
pub struct FragmentSource {
    pub text: String,
    /// The active take when the range was selected; `None` when the block had none.
    pub take: Option<u32>,
}

/// The voice a block's text is prepared for: a cloud engine's resolved provider voice (the one `synth_block_cloud` passes
/// to the preparation), not the library or cast name the block keeps.
fn effective_voice(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<Option<String>, String> {
    let own = project.engine_of(b);
    if own == "google" {
        Ok(Some(crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?.voice))
    } else if own == "openrouter" {
        Ok(Some(crate::app::voice_synthesis::model_and_voice(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?.1))
    } else if crate::engines::is_cloud(own) {
        Ok(project.settings.cloud_values.iter().find(|(k, _)| k.to_lowercase().contains("voice")).and_then(|(_, v)| v.as_str()).map(str::to_string))
    } else {
        Ok(project.voice_of(b))
    }
}

/// The markup state in force after the char `at`: the tempo and the delivery (Drama scopes, Higgs sentence tags) of the
/// words that follow. A replacement must leave it as it found it, or the audio kept after the range would sound other than
/// its text asks.
fn outgoing(text: &str, at: usize) -> (f64, String, Vec<String>) {
    (crate::text::markup::rate_at(text, at), crate::text::adapter::in_scopes("x", text, at), crate::text::adapter::sentence_tags_at(text, at))
}

/// Whether the replacement leaves the delivery of the words after the range as it found it: the state is compared at the
/// first retained spoken word, so a control the suffix itself sets before that word bounds a local change. With no word
/// after the range there is nothing whose sound the state could change.
fn outgoing_kept(text: &str, from: usize, to: usize, new_text: &str, phrase: &str) -> bool {
    let suffix: String = text.chars().skip(to).collect();
    let Some(rel) = suffix.chars().position(|c| c.is_alphanumeric()) else { return true };
    let after_new = from + phrase.chars().count();
    outgoing(text, to + rel) == outgoing(new_text, after_new + rel)
}

/// What a fragment takes from the block's preparation: the phrase to voice as the corrected block reads it, the prepared
/// words of the original block (what the check compared the take with, each with the source chars it stands for), and
/// where the phrase begins in the prepared original, whose delivery it inherits.
#[derive(Debug)]
struct PreparedFragment {
    spoken: String,
    words: Vec<crate::speech::take_fix::PreparedWord>,
    original: String,
    at: usize,
}

fn prepared_in_context(p: &SpeechPaths, project: &SpeechProject, b: &Block, from: usize, to: usize, new_text: &str) -> Result<PreparedFragment, String> {
    let stress = sp::stress_applies(project, b, &b.text);
    let entries = dictionary(p, project);
    let voice = effective_voice(p, project, b)?;
    let prepare = |text: &str| {
        preparation::prepare(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), voice.as_deref(), &entries, stress))
            .map(|d| d.text)
            .map_err(|e| t!("stress-failed", detail = e))
    };
    let before: String = b.text.chars().take(from).collect();
    let after: String = b.text.chars().skip(to).collect();
    let full = prepare(new_text)?;
    let head = prepare(&before)?;
    let tail = prepare(&after)?;
    // the splice keeps the take's audio outside the range: if the block's own preparation of that part changed, the
    // retained sound no longer says what the corrected text asks
    let old_full = prepare(&b.text)?;
    if !old_full.starts_with(&head) || !old_full.ends_with(&tail) {
        return Err(t!("speech-fragment-context"));
    }
    if !full.starts_with(&head) || !full.ends_with(&tail) || full.len() < head.len() + tail.len() {
        return Err(t!("speech-fragment-context"));
    }
    // the retained words after the range must keep the delivery the prepared block gives them: a rule may bring a control
    // only the prepared text has
    if let Some(rel) = tail.chars().position(|c| c.is_alphanumeric()) {
        let tail_chars = tail.chars().count();
        let old_at = old_full.chars().count() - tail_chars + rel;
        let new_at = full.chars().count() - tail_chars + rel;
        if outgoing(&old_full, old_at) != outgoing(&full, new_at) {
            return Err(t!("speech-fragment-context"));
        }
    }
    // the prepared projection of the block: the words the check compares the take with, each keeping the source chars it
    // stands for, so an expansion stays with the word it expands
    let words = crate::speech::take_fix::prepared_words(&old_full, &b.text);
    let at = words
        .iter()
        .find(|w| w.end > from && w.start < to)
        .or_else(|| words.iter().find(|w| w.start >= to))
        .map(|w| w.at)
        .unwrap_or(0);
    Ok(PreparedFragment { spoken: full[head.len()..full.len() - tail.len()].to_string(), words, original: old_full, at })
}

/// Re-voices only the words of the char range `from..to` (Unicode scalar indices into the block's text) of block `id`:
/// `phrase` replaces those words of the text and is voiced in the block's voice and direction, then put in place of the
/// words it replaced in the active take, by the word times recognition heard. A range that cuts a word takes the whole
/// word. A take without those times is checked first; a take voiced for another text is refused; a better take becomes
/// the active one, otherwise the take in place keeps its text as well. A text or take changed meanwhile (another window,
/// an agent) is refused whole instead of overwritten.
pub fn revoice_range(p: &SpeechPaths, pid: &str, id: &str, from: usize, to: usize, phrase: &str, source: Option<&FragmentSource>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    // the job may have waited in the queue: a text or take changed since its window measured the range moves the chars
    if source.is_some_and(|s| s.text != b.text || s.take != b.active) {
        return Err(t!("speech-fragment-edited"));
    }
    if crate::speech::take_fix::replace_chars(&b.text, from, to, phrase).is_none() {
        return Err(t!("speech-fragment-bad-range"));
    }
    if phrase.trim().is_empty() {
        return Err(t!("speech-fragment-empty"));
    }
    // the take's audio goes word by word: a phrase that cuts through a word replaces the whole word
    let (from, to, phrase) = crate::speech::take_fix::whole_selection(&b.text, from, to, phrase);
    // the chars the offsets were measured on and the take they are put into: both must still be these at the commit
    let origin_text = b.text.clone();
    let was_review = b.review.clone();
    let old = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    let old_key = old.key.clone();
    if old_key != keys(p, &project).remove(id).unwrap_or_default() {
        return Err(t!("speech-fragment-stale"));
    }
    if !old.qc.as_ref().is_some_and(|c| c.text_checked) || old.qc.as_ref().is_none_or(|c| c.timed.is_empty()) {
        progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-checking"), "pct": 10 }));
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![old.n])]), true, progress)?;
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.takes.iter().find(|t| t.n == old.n).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    // the re-check may have taken a moment: a text or take changed meanwhile would move the chars the phrase replaces
    if b.text != origin_text || b.active != Some(old.n) || old.key != old_key {
        return Err(t!("speech-fragment-edited"));
    }
    let qc = old.qc.clone().unwrap_or_default();
    let new_text = crate::speech::take_fix::replace_chars(&b.text, from, to, &phrase).ok_or_else(|| t!("speech-fragment-bad-range"))?;
    // what the block's own preparation makes of these words: the prepared original is what the check compared the take
    // with, and the delivery in force there is what the phrase inherits
    let prepared = prepared_in_context(p, &project, &b, from, to, &new_text)?;
    let (a, z) = match crate::speech::take_fix::span(&b.text, &prepared.words, &qc, old.duration, from, to) {
        crate::speech::take_fix::Span::Time(a, z) => (a, z),
        crate::speech::take_fix::Span::NoWords => return Err(t!("speech-fragment-no-words")),
        crate::speech::take_fix::Span::Shared => return Err(t!("speech-fragment-shared-word")),
    };
    // a selection of the whole take leaves none of its audio: the old guard flaws describe sound that is gone
    let replaced_all = a <= 0.01 && z >= old.duration - 0.01;
    progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-voicing"), "pct": 35 }));
    let mut one = b.clone();
    one.text = new_text.clone();
    // the fragment must sound as the block reads it: the tempo in force at its place and the delivery scopes
    // (`<whisper>…</whisper>`) around the words is the same: the phrase alone would lose the delivery the block asks for
    let rate = crate::text::markup::rate_at(&prepared.original, prepared.at);
    let engine = project.engine_of(&b);
    let drama = engine == crate::engines::models::DRAMA_TTS;
    let higgs_tags = if engine == "higgs" { crate::text::adapter::sentence_tags_at(&prepared.original, prepared.at) } else { Vec::new() };
    let scene = |text: &str| {
        if drama {
            crate::text::adapter::in_scopes(text, &prepared.original, prepared.at)
        } else if higgs_tags.is_empty() {
            text.to_string()
        } else {
            format!("{}{text}", higgs_tags.concat())
        }
    };
    let spoken = scene(prepared.spoken.trim());
    one.text = if (rate - 1.0).abs() > 1e-3 { format!("[rate:{rate}]{spoken}") } else { spoken };
    // the replacement must leave the markup in force after it as it found it, where words follow it: a rate or delivery
    // tag it brings would make the retained suffix sound other than its text asks
    if !outgoing_kept(&b.text, from, to, &new_text, &phrase) {
        return Err(t!("speech-fragment-context"));
    }
    let voiced_text = one.text.clone();
    // a pause the phrase asks for at its edge is no padding of the model: it must survive the edge trim below
    let (edge_lead, edge_tail) = edge_pauses(&voiced_text);
    // an engine caches its speech by the text and take number: a fresh number keeps a retry from replaying the rejected
    // attempt (the take itself gets its number under the commit lock)
    let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
    let (samples, _, voiced) = synth_block_spoken(p, pid, &project, &one, attempt, Some(&voiced_text))?;
    // the source take's audio may already be accelerated: the fresh phrase must sound at the same pace beside it, and only
    // the rest of the configured cap is left to the fit below — a replacement of the whole take brings no history
    let already = if replaced_all { 1.0 } else { old.fit_stretch.max(1.0) };
    let tmp = tempfile::Builder::new().prefix("fragment-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    crate::audio::media::extract_audio(&takes_dir(p, pid).join(&old.file), &wav, SR, 1)?;
    let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let piece = keep_edge_pauses(crate::audio::trim::trim_edges(&samples, SR).0, edge_lead, edge_tail, SR);
    // the source take was written at its engine tempo and then stretched: a phrase put beside the retained audio must get
    // both; a replacement of the whole take has no retained audio and starts from the normal tempo with a fresh fit
    let source_pace = if replaced_all { 1.0 } else { (old.native_speed.max(1.0) * already).max(1.0) };
    let piece = if source_pace > 1.0 + 1e-6 { at_rate(&piece, source_pace)? } else { piece };
    let piece_secs = piece.len() as f64 / sr as f64;
    let edits = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: a, to: z }];
    let out = crate::speech::take_fix::splice(&x, sr, &edits, &BTreeMap::from([(0usize, piece)]));
    // a take trimmed at its edges keeps that trim: its ends move with the splice's length change; the trim the block has
    // now is taken under the commit lock, since another window may have moved the edges while the phrase was voiced
    let delta = out.len() as f64 / sr as f64 - x.len() as f64 / sr as f64;
    let fit_cut = crate::speech::take_fix::cut_after_splice(old.cut, a, z, piece_secs, delta);
    // a longer phrase can take the block out of its cue: fit the take that comes out, measured over the part the trim
    // keeps rather than over the audio it hides
    let out_secs = out.len() as f64 / sr as f64;
    let clip = fit_cut.map_or(out_secs, |[a, z]| (z.min(out_secs) - a.max(0.0)).max(0.05));
    let fitted = fit_to_cue_clip(&project, &b, out, clip, already)?;
    let stretch = fitted.stretch;
    let out = fitted.samples;
    let n = crate::speech::edit(&p.workspace, pid, |fresh| -> Result<u32, String> {
        // the key names the text, voice, direction, engine and params the take was voiced with: any of them changed
        // meanwhile and this fragment is not the block's to overwrite
        let current_key = keys(p, fresh).remove(id).unwrap_or_default();
        let probe = {
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            if !fragment_on_same_take(block, &current_key, &origin_text, &old) {
                return Err(t!("speech-fragment-edited"));
            }
            block.clone()
        };
        // the key names the text: it is taken for the corrected phrase before the block holds it, so a take write that
        // fails leaves the block with the text and take it had
        let key = key_for_text(p, fresh, &probe, &new_text);
        // the trim the block has now: another window may have moved the take's edges while the phrase was voiced. The fit
        // above was measured over the trim the take had then, so a trim changed meanwhile is refused rather than saved
        // unfitted for the part the project now keeps
        if !trim_unchanged(&probe, &old) {
            return Err(t!("speech-fragment-edited"));
        }
        let cut = fit_cut.map(|[a, z]| [a / stretch, z / stretch]);
        let n = add_take(fresh, p, pid, id, &old, &out, sr, key, "fragment", new_text.clone(), Some(&voiced.flawed), !replaced_all)?;
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        block.text = new_text.clone();
        if let Some(take) = block.takes.iter_mut().find(|t| t.n == n) {
            take.cut = cut;
            take.fit_stretch = already * fitted.stretch;
            take.fit_lead = fitted.lead;
            take.fit_over = fitted.over;
            if replaced_all {
                fresh_synthesis(take, &voiced);
            }
        }
        // the candidate is active from this transaction: an approval of the old audio does not cover it, even when the
        // check that follows fails and the job ends in an error
        if block.active == Some(n) {
            block.review.clear();
        }
        Ok(n)
    })??;
    // a check that fails outright (a model cannot load, recognition errors) must not leave a pinned block with the corrected
    // script beside the original pinned take and its key: the source text comes back when the candidate never became active
    let failed = match check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![n])]), true, progress) {
        Ok(failed) => failed,
        Err(e) => {
            let _ = crate::speech::edit(&p.workspace, pid, |fresh| {
                if let Some(block) = fresh.block_mut(id) {
                    if block.active != Some(n) && block.text == new_text {
                        block.text = origin_text.clone();
                    }
                }
            });
            return Err(e);
        }
    };
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, c.issues.len());
    // the take the block sounds with after this job: what its saved (guard-marked) check says, not the raw check
    // `check_takes` names a failed block by, so a guard flaw keeps the fragment from passing
    let kept = crate::speech::edit(&p.workspace, pid, |fresh| {
        let block = fresh.block_mut(id)?;
        // the block was edited after this fragment was committed (another window, an agent): its text and active take
        // are not this job's to restore
        if block.text != new_text || !block.takes.iter().any(|t| t.n == n) {
            return Some((block.active, stayed_passed(block)));
        }
        let new = block.takes.iter().find(|t| t.n == n).and_then(|t| t.qc.clone()).unwrap_or_default();
        if block.active == Some(n) {
            if block.pinned.is_none() && rank(&new) > rank(&qc) {
                block.active = Some(old.n);
            }
            // the take in place keeps the text it was voiced for: a phrase whose take lost leaves no stale key behind
            if block.active != Some(n) {
                block.text = origin_text.clone();
            }
        } else if block.active == Some(old.n) {
            // a pinned take kept the block: the corrected phrase has no take of its own to carry its text
            block.text = origin_text.clone();
        }
        // anything else is another window's choice of a take made while the check ran: it is left as it is
        // a take just made has not been approved; the take retained keeps the approval it had
        if block.active == Some(n) {
            block.review.clear();
        } else if block.active == Some(old.n) {
            block.review = was_review.clone();
        }
        Some((block.active, stayed_passed(block)))
    })?;
    if let Some((kept, passed)) = kept {
        let still: Vec<String> = if passed { Vec::new() } else { vec![id.to_string()] };
        let _ = failed;
        mark_checked(p, pid, &[id.to_string()], &still)?;
        return Ok(json!({
            "mode": "fragment", "take": n, "active": kept, "adopted": kept == Some(n),
            "passed": passed, "from": a, "to": z,
        }));
    }
    Err(t!("speech-no-block", id = id.to_string()))
}

/// Whether the block under the final edit lock is still the one the phrase was cut from: the same text, the same active
/// take, and a key computed from the voice, direction, engine and params now in the project that names that take.
fn fragment_on_same_take(block: &Block, current_key: &str, origin_text: &str, old: &Take) -> bool {
    block.text == origin_text && block.active == Some(old.n) && old.key == current_key
}

/// Whether the take's trim is still the one the fragment was cut from: another window may move the waveform edges while
/// the phrase is voiced, and the fit was measured over the earlier trim, so a changed trim is refused rather than saved
/// unfitted for the part the project now keeps.
fn trim_unchanged(block: &Block, old: &Take) -> bool {
    block.takes.iter().find(|t| t.n == old.n).and_then(|t| t.cut) == old.cut
}

/// Whether the take the block sounds with passed its saved check — the guard-marked one `check_takes` writes, so a
/// defect the voicing guard reported keeps the take from counting as clean.
fn stayed_passed(block: &Block) -> bool {
    block.active.and_then(|k| block.takes.iter().find(|t| t.n == k)).and_then(|t| t.qc.clone()).unwrap_or_default().ok()
}

/// The take of the active one's sound with `out` written beside it: numbered, keyed for the text it was voiced for, made
/// active unless the block is pinned. `flawed` is the phrase's own defect list when the sound is a new one (the fragment's
/// phrase); its defects are added to the old take's, whose audio the take still carries — unless `inherit_flaws` is false
/// because the whole old take was replaced and none of its sound stays.
fn add_take(fresh: &mut SpeechProject, p: &SpeechPaths, pid: &str, id: &str, old: &Take, out: &[f32], sr: u32, key: String, source: &str, text: String, flawed: Option<&[String]>, inherit_flaws: bool) -> Result<u32, String> {
    let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
    let file = format!("{id}-{n}.flac");
    let path = takes_dir(p, pid).join(&file);
    write_flac(out, &path)?;
    let mut take = old.clone();
    take.n = n;
    take.file = file;
    take.duration = out.len() as f64 / sr as f64;
    take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    take.key = key;
    take.source = source.into();
    take.created = sp::now();
    take.qc = None;
    take.cut = None;
    take.tidy = None;
    take.native_speed = take.native_speed.max(1.0);
    // the take keeps the flaws of the audio it carries: the old take's samples stay beside the new phrase, whose own guard
    // defects are added to them; a replacement of the whole take carries none of the old sound
    if !inherit_flaws {
        take.flawed.clear();
    }
    if let Some(flawed) = flawed {
        for d in flawed {
            if !take.flawed.contains(d) {
                take.flawed.push(d.clone());
            }
        }
    }
    take.text = text;
    block.takes.push(take);
    if block.pinned.is_none() {
        block.active = Some(n);
    }
    Ok(n)
}

/// Write the synthesis the replacement phrase was made with onto the take that replaced the whole source: history and
/// repeat read the seed and the sampling here, and the old take's (or an imported recording's empty) values would lie.
fn fresh_synthesis(take: &mut Take, voiced: &Take) {
    take.seed = voiced.seed;
    take.temperature = voiced.temperature;
    take.top_k = voiced.top_k;
    take.top_p = voiced.top_p;
    take.max_tokens = voiced.max_tokens;
    take.synth_secs = voiced.synth_secs;
    take.retried = voiced.retried.clone();
    take.first_ms = voiced.first_ms;
    take.heard_ms = voiced.heard_ms;
    take.native_speed = voiced.native_speed.max(1.0);
}

/// A take of block `id` by each side of a blind comparison: the engine and voice set on a copy of the block, the take
/// kept beside the others and the active one left as it was; the answer is the take of each side in order.
pub fn ab_takes(p: &SpeechPaths, pid: &str, id: &str, sides: &[sp::AbSide], progress: &dyn Fn(Value)) -> Result<Value, String> {
    if sides.len() != 2 {
        return Err(t!("speech-ab-two"));
    }
    let mut made = Vec::new();
    for (i, side) in sides.iter().enumerate() {
        if crate::engines::is_cloud(&side.engine) || crate::engines::get(&side.engine).is_none() {
            return Err(t!("speech-ab-engine", engine = side.engine.clone()));
        }
        if crate::jobs::current().is_some_and(|c| c.is_cancelled()) {
            return Err(crate::jobs::CANCELLED.to_string());
        }
        progress(json!({ "type": "progress", "stage": "speech_ab", "msg": t!("speech-ab-side", n = (i + 1) as i64), "pct": (i * 50) as i64 }));
        let mut project = crate::speech::load(&p.workspace, pid)?;
        let block = project.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        block.engine = Some(side.engine.clone());
        if side.voice.is_some() {
            block.voice = side.voice.clone();
        }
        let b = block.clone();
        let key = keys(p, &project).remove(id).unwrap_or_default();
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = b.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
        let (samples, _, mut take) = synth_block(p, pid, &project, &b, attempt)?;
        let n = crate::speech::edit(&p.workspace, pid, |fresh| -> Result<u32, String> {
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            let n = block.takes.iter().map(|t| t.n).max().unwrap_or(0) + 1;
            let file = format!("{}-{n}.flac", b.id);
            let path = takes_dir(p, pid).join(&file);
            write_flac(&samples, &path)?;
            take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
            take.n = n;
            take.file = file;
            take.key = key;
            take.source = "ab".into();
            block.takes.push(take);
            Ok(n)
        })??;
        made.push(n);
    }
    Ok(json!({ "takes": made }))
}

fn mark_checked(p: &SpeechPaths, pid: &str, checked: &[String], failed: &[String]) -> Result<(), String> {
    crate::speech::edit(&p.workspace, pid, |fresh| {
        let keys = keys(p, fresh);
        for id in checked {
            let key = keys.get(id).cloned().unwrap_or_default();
            let Some(block) = fresh.block_mut(id) else { continue };
            if !failed.contains(id) {
                if block.error.as_ref().is_some_and(|e| e.key == key) {
                    block.error = None;
                }
                continue;
            }
            let qc = block.active.and_then(|n| block.takes.iter().find(|t| t.n == n)).and_then(|t| t.qc.clone()).unwrap_or_default();
            let text = if qc.text_checked && !qc.passed {
                t!("speech-qc-failed", heard = qc.heard.clone())
            } else if qc.similar == Some(false) {
                t!("speech-qc-unlike", similarity = format!("{:.2}", qc.similarity.unwrap_or(0.0)))
            } else {
                t!("speech-qc-defects", list = crate::audio::qc::issue_names(&qc.issues))
            };
            block.error = Some(sp::BlockError { key, text });
        }
    })
}

/// The ready blocks' takes checked by recognition after the fact: those of `ids`, or every one not checked yet.
pub fn check_ready(p: &SpeechPaths, pid: &str, ids: Option<&[String]>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let keys = keys(p, &project);
    let made: BTreeMap<String, Vec<u32>> = project
        .blocks()
        .filter_map(|b| {
            let key = keys.get(&b.id).map(String::as_str).unwrap_or_default();
            let take = voiced(b, sp::status(b, key), key)?;
            let wanted = match ids {
                Some(ids) => ids.contains(&b.id),
                None => !take.qc.as_ref().is_some_and(|c| c.text_checked),
            };
            wanted.then(|| (b.id.clone(), vec![take.n]))
        })
        .collect();
    let failed = if made.is_empty() { Vec::new() } else { check_takes(p, pid, &made, true, progress)? };
    mark_checked(p, pid, &made.keys().cloned().collect::<Vec<_>>(), &failed)?;
    Ok(json!({ "checked": made.len(), "failed": failed }))
}

/// What would go wrong voicing the project, found before voicing it: block by block, an `error` stops the block from
/// being voiced as written, a `warn` voices it but not all of it as the text says.
pub fn lint(p: &SpeechPaths, project: &SpeechProject) -> Vec<Value> {
    let entries = dictionary(p, project);
    let library = crate::voices::list(&p.voices_dir).0;
    let mut out = Vec::new();
    let mut issue = |block: &str, level: &str, kind: &str, detail: Value| out.push(json!({ "block": block, "level": level, "kind": kind, "detail": detail }));
    for b in project.blocks().filter(|b| !b.hidden) {
        if crate::speech::text::visible(&b.text).trim().is_empty() {
            issue(&b.id, "error", "empty", Value::Null);
            continue;
        }
        let engine_id = project.engine_of(b);
        let Some(engine) = crate::engines::get(engine_id) else {
            issue(&b.id, "error", "engine", json!(engine_id));
            continue;
        };
        if let Some(why) = &engine.unavailable {
            issue(&b.id, "error", "engine_unavailable", json!({ "engine": engine.name, "why": why }));
        }
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
        if !lang.is_empty() && !engine.languages.is_empty() && !engine.languages.contains(&lang.as_str()) {
            issue(&b.id, "error", "language", json!({ "engine": engine.name, "lang": lang }));
        }
        let voice = project.voice_of(b);
        let preset = voice.as_deref().is_some_and(|v| engine.presets.iter().any(|x| x.id == v));
        match voice.as_deref().filter(|_| !preset) {
            None if engine.needs_voice => issue(&b.id, "error", "no_voice", json!({ "engine": engine.name })),
            Some(v) if engine.clone != "none" => match library.iter().find(|x| x.name == v) {
                None => issue(&b.id, "error", "voice_missing", json!({ "voice": v })),
                Some(x) if engine.ref_text_required && x.transcript.as_deref().is_none_or(|t| t.trim().is_empty()) => issue(&b.id, "error", "ref_text", json!({ "engine": engine.name, "voice": v })),
                _ => {}
            },
            _ => {}
        }
        for (problem, markup) in crate::speech::text::markup_problems(&b.text) {
            issue(&b.id, "warn", "markup", json!({ "problem": problem, "text": markup }));
        }
        if !b.direction.trim().is_empty() && !engine.direction {
            issue(&b.id, "warn", "direction_ignored", json!({ "engine": engine.name }));
        }
        let prepared = match preparation::prepare(&b.text, &prep_opts(p, project, project.lang_of(b), engine_id, voice.as_deref(), &entries, false)) {
            Ok(x) => x,
            Err(e) => {
                issue(&b.id, "error", "prepare", json!(e));
                continue;
            }
        };
        if !prepared.ignored.unknown_tags.is_empty() {
            issue(&b.id, "warn", "tags_ignored", json!({ "engine": engine.name, "tags": prepared.ignored.unknown_tags }));
        }
        if prepared.ignored.stress || prepared.ignored.phonemes || prepared.ignored.accent {
            issue(&b.id, "warn", "marks_ignored", json!({ "engine": engine.name, "stress": prepared.ignored.stress, "phonemes": prepared.ignored.phonemes, "accent": prepared.ignored.accent }));
        }
        if !prepared.unknown.is_empty() {
            issue(&b.id, "warn", "unread", json!(prepared.unknown));
        }
        if !prepared.broken.is_empty() {
            issue(&b.id, "error", "dictionary", json!(prepared.broken.iter().map(|(rule, why)| json!({ "rule": rule, "why": why })).collect::<Vec<_>>()));
        }
    }
    out
}

pub struct ExportOpts {
    pub format: String,
    pub chapter: Option<String>,
    /// Пакет: каждый блок — свой файл с громкостью по пресету.
    pub per_block: bool,
    /// Длинная книга — частями не длиннее стольких минут (по границам глав).
    pub part_minutes: Option<u32>,
    /// A file per chapter, all levelled as one book: the loudness is set on the whole mix before it is cut, so the
    /// chapters keep their levels against each other.
    pub per_chapter: bool,
    /// Beside the file a ZIP with a track per speaker, as long as the file, with only that speaker's lines in their
    /// places and the file's own gain on them, so the tracks add up to the file.
    pub stems: bool,
    /// Экспортировать, хотя дубли не влезли в реплику по длительности.
    pub allow_duration: bool,
    /// Экспортировать готовое, пропустив блоки без дубля (не озвучены, упали, файл дубля пропал).
    pub allow_unvoiced: bool,
    pub quality: crate::audio::media::Quality,
}

/// Склеить проект в файл `exports/<имя>.<формат>`.
pub fn export(p: &SpeechPaths, pid: &str, opts: &ExportOpts, progress: &dyn Fn(Value)) -> Result<Value, String> {
    if !crate::audio::media::EXPORT_FORMATS.contains(&opts.format.as_str()) {
        return Err(t!("media-bad-format", format = opts.format.clone()));
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let check = export_check(p, pid, &project);
    // allow_unvoiced lets the done part export: a block with no usable take (not voiced, failed, or its take file
    // gone) is left out of the file and counted; "duration" (a take that is there but too long) is allow_duration's.
    let skip_unvoiced: std::collections::HashSet<String> = if opts.allow_unvoiced {
        check
            .iter()
            .filter(|x| x["state"] != "duration" && x["state"] != "modified")
            .filter_map(|x| x["block"].as_str().map(str::to_string))
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    let problems: Vec<Value> = check
        .into_iter()
        .filter(|x| !(opts.allow_duration && x["state"] == "duration"))
        .filter(|x| !(opts.allow_unvoiced && x["state"] != "duration"))
        .collect();
    if !problems.is_empty() {
        return Err(t!("speech-export-not-ready", count = problems.len() as i64));
    }
    let blocks: Vec<&Block> = project
        .chapters
        .iter()
        .filter(|c| opts.chapter.as_ref().is_none_or(|id| &c.id == id))
        .flat_map(|c| c.blocks.iter())
        .filter(|b| !b.hidden && !sp::says_nothing(&b.text) && !skip_unvoiced.contains(&b.id))
        .collect();
    if blocks.is_empty() {
        return Err(t!("speech-export-empty"));
    }
    let dir = p.workspace.join(pid);
    let work = tempfile::Builder::new().prefix("export-").tempdir_in(&dir).map_err(|e| e.to_string())?;
    if opts.per_block {
        return export_clips(p, pid, &project, &blocks, opts, work.path(), progress);
    }
    let mut mix: Vec<f32> = Vec::new();
    let mut placer = Placer::new(&project, SR);
    let mut marks: Vec<Value> = Vec::new();
    let mut prev_audio: Option<(usize, Vec<f32>)> = None;
    let mut cues: Vec<(f64, f64, String, String)> = Vec::new();
    // each block's place in the file and the words recognition timed in its take, for synced text
    let mut timed: Vec<(f64, f64, String, String, Vec<(String, f64, f64)>)> = Vec::new();
    let chapter_of: std::collections::HashMap<&str, usize> = project.chapters.iter().enumerate().flat_map(|(ci, c)| c.blocks.iter().map(move |b| (b.id.as_str(), ci))).collect();
    let mut chapter_starts: Vec<(usize, f64)> = Vec::new();
    let mut prev_end: Option<usize> = None;
    // how each block was voiced, for the recipe written next to the file
    let mut made: Vec<(f64, Value)> = Vec::new();
    let mut stems: std::collections::BTreeMap<String, Vec<f32>> = std::collections::BTreeMap::new();
    let mut prev_speaker = String::new();
    for (i, b) in blocks.iter().enumerate() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-block", n = (i + 1) as i64, total = blocks.len() as i64), "pct": (i * 90 / blocks.len()) as i64 }));
        let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).ok_or_else(|| t!("speech-export-not-ready", count = 1))?;
        let src = takes_dir(p, pid).join(&take.file);
        let wav = work.path().join(format!("{i}.wav"));
        crate::audio::media::extract_audio(&src, &wav, SR, 1)?;
        let (samples, _) = crate::audio::wavio::read_mono_f32(&wav)?;
        let samples = match take.cut {
            Some([a, z]) => {
                let a = ((a * SR as f64) as usize).min(samples.len());
                samples[a..((z * SR as f64) as usize).clamp(a, samples.len())].to_vec()
            }
            None => samples,
        };
        let tidied = project.settings.tidy_pauses.then(|| {
            if crate::text::markup::has_explicit_pause(&b.text) {
                crate::audio::trim::tidy_keeping_pauses(&samples, SR)
            } else {
                crate::audio::trim::tidy(&samples, SR)
            }
        });
        let place = |secs: f64| tidied.as_ref().map_or(secs, |t| t.at(secs));
        let samples = match &tidied { Some(t) => t.samples.clone(), None => samples };
        let mut samples = match project.fx_of(b) {
            Some(fx) => crate::voices::fx::apply(&samples, SR, fx)?,
            None => samples,
        };
        if project.settings.level_pieces {
            crate::audio::loudness::level_piece(&mut samples, SR);
        }
        b.mix.apply(&mut samples, SR);
        let at = placer.place(b, take.fit_lead, samples.len());
        if let Some((prev_at, prev)) = prev_audio.as_ref().filter(|(pa, pv)| b.cut_previous && at < pa + pv.len()) {
            cut_tail(&mut mix, *prev_at, prev, at);
            if let Some(track) = stems.get_mut(&prev_speaker) {
                cut_tail(track, *prev_at, prev, at);
            }
            let cut = at as f64 / SR as f64;
            if let Some(m) = marks.last_mut() {
                m["end"] = json!(cut);
            }
            if let Some(c) = cues.last_mut() {
                c.1 = cut;
            }
            if let Some(t) = timed.last_mut() {
                t.1 = cut;
                t.4.retain(|w| w.1 < cut);
            }
            prev_end = Some(at);
        }
        marks.push(json!({ "block": b.id, "start": at as f64 / SR as f64, "end": (at + samples.len()) as f64 / SR as f64 }));
        if let Some(ci) = chapter_of.get(b.id.as_str()) {
            if chapter_starts.last().is_none_or(|(last, _)| last != ci) {
                chapter_starts.push((*ci, at as f64 / SR as f64));
            }
        }
        cues.push((at as f64 / SR as f64, (at + samples.len()) as f64 / SR as f64, b.speaker.clone(), crate::speech::text::visible(&b.text)));
        made.push((at as f64 / SR as f64, recipe_block(b, take)));
        let [from, to] = take.cut.unwrap_or([0.0, f64::INFINITY]);
        let words = take.qc.as_ref().map(|q| q.timed.iter().filter(|(_, a, z)| *a >= from && *z <= to).map(|(w, a, z)| (w.clone(), at as f64 / SR as f64 + place(a - from), at as f64 / SR as f64 + place(z - from))).collect()).unwrap_or_default();
        timed.push((at as f64 / SR as f64, (at + samples.len()) as f64 / SR as f64, b.speaker.clone(), crate::speech::text::visible(&b.text), words));
        if mix.len() < at + samples.len() {
            mix.resize(at + samples.len(), 0.0);
        }
        if let Some(end) = prev_end.filter(|_| project.settings.breaths) {
            let gap = at.saturating_sub(end) as f64 / SR as f64;
            if (0.40..=1.80).contains(&gap) {
                let level = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt();
                let b = breath(SR, i, level);
                let margin = (0.04 * SR as f64) as usize;
                let b_at = at.saturating_sub(b.len() + margin).max(end + margin);
                for (k, s) in b.iter().enumerate().take(at.saturating_sub(b_at)) {
                    mix[b_at + k] += *s;
                }
                if opts.stems {
                    let track = stems.entry(blocks[i].speaker.clone()).or_default();
                    if track.len() < at {
                        track.resize(at, 0.0);
                    }
                    for (k, s) in b.iter().enumerate().take(at.saturating_sub(b_at)) {
                        track[b_at + k] += *s;
                    }
                }
            }
        }
        for (k, s) in samples.iter().enumerate() {
            mix[at + k] += *s;
        }
        if opts.stems {
            let track = stems.entry(b.speaker.clone()).or_default();
            if track.len() < at + samples.len() {
                track.resize(at + samples.len(), 0.0);
            }
            for (k, s) in samples.iter().enumerate() {
                track[at + k] += *s;
            }
        }
        prev_speaker = b.speaker.clone();
        prev_end = Some(at + samples.len());
        if let Some(own) = b.pause_ms.filter(|_| i + 1 == blocks.len()) {
            mix.resize(mix.len() + (SR as i64 * own.max(0) / 1000) as usize, 0.0);
        }
        prev_audio = Some((at, samples));
    }
    if !project.tracks.is_empty() && opts.chapter.is_none() {
        crate::speech::tracks::mix_in(&p.workspace, pid, &project, SR, &mut mix, work.path(), opts.stems.then_some(&mut stems))?;
    }
    progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-loudness"), "pct": 92 }));
    let unlevelled = opts.stems.then(|| mix.clone());
    let levelled = match loudness(&project.settings.loudness) {
        Some((i, tp, _)) => Some(crate::audio::loudness::level(&mut mix, SR, i, peak_for(&opts.format, tp), project.settings.loudness != "acx")?),
        None => None,
    };
    let acx = project.settings.loudness == "acx";
    if acx {
        let head = 0.8;
        crate::speech::acx::room_tone(&mut mix, SR, head, 2.0);
        chapter_starts.iter_mut().for_each(|c| c.1 += head);
        cues.iter_mut().for_each(|c| {
            c.0 += head;
            c.1 += head;
        });
        made.iter_mut().for_each(|m| m.0 += head);
        timed.iter_mut().for_each(|t| {
            t.0 += head;
            t.1 += head;
            t.4.iter_mut().for_each(|w| {
                w.1 += head;
                w.2 += head;
            });
        });
    } else if project.settings.room_tone {
        crate::speech::acx::room_tone(&mut mix, SR, 0.0, 0.0);
    }
    let acx_report = if acx { Some(crate::speech::acx::report(&mix, SR)?) } else { None };
    if let Some(before) = &unlevelled {
        let after = &mix[if acx { (0.8 * SR as f64) as usize } else { 0 }..];
        let head = mix.len() - after.len();
        let gains = gain_envelope(before, after);
        for track in stems.values_mut() {
            track.resize(before.len(), 0.0);
            track.iter_mut().zip(&gains).for_each(|(s, g)| *s *= g);
            track.splice(0..0, std::iter::repeat_n(0.0, head));
            track.resize(mix.len(), 0.0);
        }
    }
    let exports = dir.join("exports");
    std::fs::create_dir_all(&exports).map_err(|e| format!("{}: {e}", exports.display()))?;
    let base = file_stem(&project.name, opts.chapter.as_deref().and_then(|id| project.chapters.iter().find(|c| c.id == id)).map(|c| c.title.as_str()));
    let total = mix.len() as f64 / SR as f64;
    let chapters: Vec<(f64, f64, String)> = chapter_starts
        .iter()
        .enumerate()
        .map(|(k, (ci, a))| {
            let z = chapter_starts.get(k + 1).map(|n| n.1).unwrap_or(total);
            let title = project.chapters[*ci].title.trim();
            (*a, z, if title.is_empty() { t!("speech-chapter-n", n = (k + 1) as i64) } else { title.to_string() })
        })
        .collect();
    let cuts = match opts.part_minutes.filter(|m| *m > 0 && total > *m as f64 * 60.0) {
        _ if opts.per_chapter => chapters.iter().skip(1).map(|c| c.0).collect(),
        Some(m) => part_cuts(total, m as f64 * 60.0, &chapters.iter().map(|c| c.0).collect::<Vec<_>>(), &cues.iter().map(|c| c.0).collect::<Vec<_>>()),
        None => Vec::new(),
    };
    let bounds: Vec<(f64, f64)> = std::iter::once(0.0).chain(cuts.iter().copied()).zip(cuts.iter().copied().chain(std::iter::once(total))).collect();
    let voice = project.settings.voice.clone().unwrap_or_default();
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    if bounds.len() > 1 && !project.settings.export_name.is_empty() {
        let keys = name_keys(&project.settings.export_name, &EXPORT_NAME_KEYS)?;
        let numbered = keys.iter().any(|key| *key == "n" || sequence_width(key).is_some());
        if !numbered && !(opts.per_chapter && keys.contains(&"chapter")) {
            return Err(t!("speech-name-template-same", template = project.settings.export_name.clone(), count = bounds.len() as i64));
        }
    }
    let mut outputs = Vec::new();
    let mut tag_problems: Vec<String> = Vec::new();
    for (k, (a, z)) in bounds.iter().enumerate() {
        let chapter_title = (opts.per_chapter && bounds.len() > 1).then(|| chapters[k].2.clone());
        let name = match &chapter_title {
            _ if !project.settings.export_name.is_empty() => {
                let chapter = chapter_title.clone().or_else(|| chapters.iter().find(|c| c.0 >= *a - 1e-6).map(|c| c.2.clone())).unwrap_or_default();
                fill_name(&project.settings.export_name, &[("project", &project.name), ("chapter", &chapter), ("n", &format!("{:02}", k + 1)), ("date", &today)])
            }
            Some(title) => format!("{:02} {}", k + 1, file_stem(&project.name, Some(title))),
            None if bounds.len() > 1 => format!("{base} ({})", t!("speech-part-n", n = (k + 1) as i64)),
            None => base.clone(),
        };
        let within = |s: f64| s >= *a - 1e-6 && s < *z - 1e-6;
        let part_chapters: Vec<(f64, f64, String)> = chapters.iter().filter(|c| within(c.0)).map(|(s, e, t)| (s - a, e.min(*z) - a, t.clone())).collect();
        let part_cues: Vec<(f64, f64, String, String)> = cues.iter().filter(|c| within(c.0)).map(|(s, e, w, t)| (s - a, e - a, w.clone(), t.clone())).collect();
        let part_timed: Vec<(f64, f64, String, String, Vec<(String, f64, f64)>)> = timed
            .iter()
            .filter(|t| within(t.0))
            .map(|(s, e, w, t, words)| (s - a, e - a, w.clone(), t.clone(), words.iter().map(|(x, ws, we)| (x.clone(), ws - a, we - a)).collect()))
            .collect();
        let from = (a * SR as f64) as usize;
        let to = ((z * SR as f64) as usize).min(mix.len());
        let file = format!("{name}.{}", opts.format);
        let target = exports.join(&file);
        let meta = crate::audio::media::AudioMeta {
            title: match &chapter_title {
                Some(title) => title.clone(),
                None if bounds.len() > 1 => format!("{} ({})", project.name, t!("speech-part-n", n = (k + 1) as i64)),
                None => project.name.clone(),
            },
            artist: project.book.as_ref().map(|b| b.author.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| voice.clone()),
            album: project.book.as_ref().map(|b| b.title.clone()).unwrap_or_default(),
            comment: format!("Speech Studio · {}", crate::engines::get(&project.settings.engine).map(|e| e.name).unwrap_or("")),
            genre: if project.book.is_some() { "Audiobook".into() } else { String::new() },
            chapters: if part_chapters.len() > 1 { part_chapters.clone() } else { Vec::new() },
            cover: project.book.as_ref().and_then(|b| b.cover.as_ref()).map(|c| dir.join(c)),
            lyrics: lrc(&part_timed),
        };
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-encoding", n = (k + 1) as i64, total = bounds.len() as i64), "pct": 94 + (k * 5 / bounds.len()) as i64 }));
        // the file is made beside its place and takes it only when it is whole: a failed encoding leaves the file
        // exported before under this name as it was
        let unfinished = exports.join(format!("{name}.part.{}", opts.format));
        let encoded = (|| -> Result<(), String> {
            match opts.format.as_str() {
                // FLAC and MP3 as the music studios write them: libFLAC 24-bit and LAME from audio-post, tags by lofty
                "flac" | "mp3" if !(opts.format == "flac" && opts.quality.bits == Some(16)) => {
                    let fail = |e: String| format!("{}: {e}", target.display());
                    let mut file = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(&unfinished).map_err(|e| fail(e.to_string()))?;
                    if opts.format == "mp3" {
                        let (rate, kbps) = if acx { (44_100, MP3_KBPS) } else { (opts.quality.rate.unwrap_or(48_000), opts.quality.kbps.unwrap_or(MP3_KBPS)) };
                        let mut sink = std::io::BufWriter::new(&mut file);
                        audio_post::encode::mp3_dual_mono(&mix[from..to], SR, rate, kbps, &mut sink).map_err(|e| fail(e.to_string()))?;
                        std::io::Write::flush(&mut sink).map_err(|e| fail(e.to_string()))
                    } else {
                        audio_post::encode::flac_dual_mono(&mix[from..to], SR, opts.quality.rate.unwrap_or(SR), &mut file).map_err(|e| fail(e.to_string()))
                    }
                }
                _ => {
                    let joined = work.path().join(format!("part-{k}.wav"));
                    crate::audio::wavio::write_mono_f32(&joined, &mix[from..to], SR)?;
                    crate::audio::media::encode_audio_meta(&joined, &unfinished, &opts.format, acx, &meta, &opts.quality)
                }
            }
        })();
        if let Err(e) = encoded.and_then(|()| std::fs::rename(&unfinished, &target).map_err(|e| format!("{}: {e}", target.display()))) {
            if unfinished.exists() {
                if let Err(gone) = std::fs::remove_file(&unfinished) {
                    tracing::error!("[ERROR] the unfinished export {} is left: {gone}", unfinished.display());
                }
            }
            return Err(e);
        }
        if crate::audio::tagging::taggable(&target) {
            let cover = meta.cover.as_ref().and_then(|c| std::fs::read(c).ok().map(|bytes| (if c.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { "image/png" } else { "image/jpeg" }.to_string(), bytes)));
            let tags = crate::audio::tagging::TrackTags {
                title: meta.title.clone(),
                album: if meta.album.is_empty() { "Speech Studio".into() } else { meta.album.clone() },
                // as the studios name the engine the performer when nobody else is
                artist: if meta.artist.is_empty() { crate::engines::get(&project.settings.engine).map(|e| e.name.to_string()).unwrap_or_default() } else { meta.artist.clone() },
                genre: Some(meta.genre.clone()).filter(|g| !g.is_empty()),
                lyrics: Some(meta.lyrics.clone()).filter(|l| !l.is_empty()),
                bpm: None,
                cover,
            };
            // as in the studios a tag never loses the file: the problem is logged and named in the answer
            if let Err(e) = crate::audio::tagging::write_tags(&target, &tags).and_then(|()| crate::audio::tagging::write_chapters(&target, &part_chapters)) {
                tracing::error!("[ERROR] could not tag {}: {e:#}", target.display());
                tag_problems.push(format!("{file}: {e:#}"));
            }
        }
        let chapter_list = (part_chapters.len() > 1).then(|| format!("{name}.chapters.txt"));
        if let Some(list) = &chapter_list {
            let text: String = part_chapters.iter().map(|(s, _, t)| format!("{}\t{t}\n", hms(*s))).collect();
            std::fs::write(exports.join(list), text).map_err(|e| format!("{list}: {e}"))?;
        }
        let subtitles = format!("{name}.srt");
        std::fs::write(exports.join(&subtitles), srt(&part_cues)).map_err(|e| format!("{subtitles}: {e}"))?;
        let rows: Vec<crate::listening::subtitles::Row> = part_cues.iter().map(|(a, z, who, text)| crate::listening::subtitles::Row { start: *a, end: *z, speaker: who.clone(), text: text.clone(), words: Vec::new() }).collect();
        let mut subtitle_files = vec![subtitles.clone()];
        for format in ["vtt", "ass"] {
            let text = crate::listening::subtitles::render_rows(&rows, format, &crate::listening::subtitles::Opts { speakers: true, times: true, rules: None, digits: false }).unwrap_or_default();
            let file = format!("{name}.{format}");
            std::fs::write(exports.join(&file), text).map_err(|e| format!("{file}: {e}"))?;
            subtitle_files.push(file);
        }
        let table = format!("{name}.csv");
        let rows: Vec<(&(f64, f64, String, String), &(f64, Value))> = cues.iter().zip(made.iter()).filter(|(c, _)| within(c.0)).collect();
        std::fs::write(exports.join(&table), lines_csv(&rows, &chapters, *a)?).map_err(|e| format!("{table}: {e}"))?;
        let lyrics = format!("{name}.lrc");
        std::fs::write(exports.join(&lyrics), lrc(&part_timed)).map_err(|e| format!("{lyrics}: {e}"))?;
        subtitle_files.push(lyrics);
        let recipe = format!("{file}.recipe.json");
        let body = json!({
            "made_with": format!("Speech Studio {}", env!("CARGO_PKG_VERSION")),
            "project": project.name,
            "file": file,
            "export": { "format": opts.format, "quality": opts.quality, "chapter": opts.chapter, "part": (bounds.len() > 1).then_some(k + 1), "parts": bounds.len() },
            "settings": project.settings,
            "blocks": made.iter().filter(|m| within(m.0)).map(|(s, m)| { let mut m = m.clone(); m["start"] = json!(s - a); m }).collect::<Vec<_>>(),
        });
        std::fs::write(exports.join(&recipe), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{recipe}: {e}"))?;
        let timings = format!("{name}.timings.json");
        let timed_blocks = json!(part_timed.iter().map(|(s, e, who, text, words)| json!({ "start": s, "end": e, "speaker": who, "text": text, "words": words.iter().map(|(w, ws, we)| json!({ "word": w, "start": ws, "end": we })).collect::<Vec<_>>() })).collect::<Vec<_>>());
        let body = json!({ "file": file, "blocks": timed_blocks });
        std::fs::write(exports.join(&timings), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{timings}: {e}"))?;
        let player = format!("{name}.player.html");
        std::fs::write(exports.join(&player), crate::speech::read_along::player_html(&project.name, &file, &timed_blocks)).map_err(|e| format!("{player}: {e}"))?;
        outputs.push(json!({ "file": file, "table": table, "subtitles": subtitles, "subtitle_files": subtitle_files, "timings": timings, "player": player, "recipe": recipe, "chapters": chapter_list, "path": target.to_string_lossy(), "duration": z - a }));
    }
    let stems_zip = if opts.stems && !stems.is_empty() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-stems", count = stems.len() as i64), "pct": 99 }));
        let zip_name = format!("{base} - {}.zip", t!("speech-by-speaker"));
        let path = exports.join(&zip_name);
        let file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        // FLAC is compressed already, and a track is mostly silence it squeezes well
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (k, (speaker, track)) in stems.iter().enumerate() {
            let bytes = audio_post::encode::flac(&audio_post::Stereo::new(track.clone(), track.clone(), SR)).map_err(|e| e.to_string())?;
            zip.start_file(format!("{:02} {}.flac", k + 1, file_stem(speaker, None)), options).map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut zip, &bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
        Some(zip_name)
    } else {
        None
    };
    let mut built: Vec<String> = Vec::new();
    for out in &outputs {
        for key in ["file", "table", "timings", "player", "recipe", "chapters"] {
            built.extend(out[key].as_str().map(str::to_string));
        }
        built.extend(out["subtitle_files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string));
    }
    built.extend(stems_zip.clone());
    let manifest = format!("{base}.sha256");
    std::fs::write(exports.join(&manifest), sha256_manifest(&exports, &built)?).map_err(|e| format!("{manifest}: {e}"))?;
    let first = outputs.first().cloned().unwrap_or(Value::Null);
    Ok(json!({ "manifest": manifest, "stems": stems_zip, "table": first["table"], "file": first["file"], "subtitles": first["subtitles"], "subtitle_files": first["subtitle_files"], "timings": first["timings"], "player": first["player"], "recipe": first["recipe"], "chapters": first["chapters"], "path": first["path"], "parts": if outputs.len() > 1 { Value::Array(outputs) } else { Value::Null }, "tag_problems": tag_problems, "acx": acx_report, "duration": total, "marks": marks, "skipped": skip_unvoiced.len(), "lufs_before": levelled.map(|l| l.before), "lufs": levelled.map(|l| l.after) }))
}

/// How a block was voiced: the take in the file and what made it, to make it again.
fn recipe_block(b: &Block, take: &Take) -> Value {
    json!({
        "block": b.id, "speaker": b.speaker, "text": take.text, "take": take.n, "engine": take.engine, "voice": take.voice,
        "seed": take.seed, "temperature": take.temperature, "top_k": take.top_k, "top_p": take.top_p, "max_tokens": take.max_tokens,
        "direction": take.direction, "source": take.source, "wer": take.qc.as_ref().map(|q| q.wer),
    })
}

/// Where a long export is cut into parts of at most `limit` seconds: at the last chapter start that keeps a part under
/// it, else at the last block start; a single block longer than the limit stays whole.
fn part_cuts(total: f64, limit: f64, chapters: &[f64], blocks: &[f64]) -> Vec<f64> {
    let mut cuts = Vec::new();
    let mut start = 0.0;
    while total - start > limit {
        let inside = |marks: &[f64]| marks.iter().copied().filter(|m| *m > start + 1e-6 && *m <= start + limit).fold(None, |best: Option<f64>, m| Some(best.map_or(m, |b| b.max(m))));
        let cut = inside(chapters).or_else(|| inside(blocks)).or_else(|| blocks.iter().copied().find(|m| *m > start + 1e-6));
        match cut {
            Some(c) => {
                cuts.push(c);
                start = c;
            }
            None => break,
        }
    }
    cuts
}

/// Пакет: каждый блок — отдельный файл `exports/<проект>/<NNN> <имя>.<формат>`, громкость — по пресету каждого.
fn export_clips(p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: &[&Block], opts: &ExportOpts, work: &Path, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let base = file_stem(&project.name, None);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let folder = p.workspace.join(pid).join("exports").join(&base);
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut files = Vec::new();
    let mut made = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        progress(json!({ "type": "progress", "stage": "speech_export", "msg": t!("speech-export-block", n = (i + 1) as i64, total = blocks.len() as i64), "pct": (i * 100 / blocks.len()) as i64 }));
        let take = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).ok_or_else(|| t!("speech-export-not-ready", count = 1))?;
        let wav = work.join(format!("{i}.wav"));
        crate::audio::media::extract_audio(&takes_dir(p, pid).join(&take.file), &wav, SR, 1)?;
        let (samples, _) = crate::audio::wavio::read_mono_f32(&wav)?;
        let samples = if project.settings.tidy_pauses {
            if crate::text::markup::has_explicit_pause(&b.text) {
                crate::audio::trim::tidy_keeping_pauses(&samples, SR).samples
            } else {
                crate::audio::trim::tidy(&samples, SR).samples
            }
        } else {
            samples
        };
        let mut samples = match project.fx_of(b) {
            Some(fx) => crate::voices::fx::apply(&samples, SR, fx)?,
            None => samples,
        };
        b.mix.apply(&mut samples, SR);
        if let Some((target, tp, _)) = loudness(&project.settings.loudness) {
            crate::audio::loudness::level(&mut samples, SR, target, peak_for(&opts.format, tp), project.settings.loudness != "acx")?;
        }
        crate::audio::wavio::write_mono_f32(&wav, &samples, SR)?;
        let label = if b.note.trim().is_empty() { crate::speech::text::visible(&b.text).chars().take(40).collect::<String>() } else { b.note.trim_end_matches(".txt").to_string() };
        let stem = if project.settings.clip_name.is_empty() {
            format!("{:03} {}", i + 1, file_stem(&label, None))
        } else {
            let chapter = project.chapters.iter().find(|c| c.blocks.iter().any(|x| x.id == b.id)).map(|c| c.title.as_str()).unwrap_or_default();
            fill_name(&project.settings.clip_name, &[("project", &project.name), ("chapter", chapter), ("n", &format!("{:03}", i + 1)), ("date", &today), ("speaker", &b.speaker), ("text", &label), ("block", &b.id)])
        };
        if files.contains(&format!("{base}/{stem}.{}", opts.format)) {
            return Err(t!("speech-name-template-same", template = project.settings.clip_name.clone(), count = blocks.len() as i64));
        }
        let name = format!("{stem}.{}", opts.format);
        let meta = crate::audio::media::AudioMeta { title: crate::speech::text::visible(&b.text), artist: project.voice_of(b).unwrap_or_default(), album: project.name.clone(), ..Default::default() };
        crate::audio::media::encode_audio_meta(&wav, &folder.join(&name), &opts.format, project.settings.loudness == "acx", &meta, &opts.quality)?;
        let mut how = recipe_block(b, take);
        how["file"] = json!(name);
        made.push(how);
        files.push(format!("{base}/{name}"));
    }
    let body = json!({
        "made_with": format!("Speech Studio {}", env!("CARGO_PKG_VERSION")),
        "project": project.name,
        "export": { "format": opts.format, "quality": opts.quality, "chapter": opts.chapter, "per_block": true },
        "settings": project.settings,
        "blocks": made,
    });
    let recipe = folder.join("recipe.json");
    std::fs::write(&recipe, serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", recipe.display()))?;
    Ok(json!({ "files": files, "recipe": format!("{base}/recipe.json"), "folder": folder.to_string_lossy() }))
}

fn hms(t: f64) -> String {
    let s = t.max(0.0).round() as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn srt_time(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// Synced text in LRC: a line per block at its start, word by word (enhanced LRC `<mm:ss.xx>`) where its take was timed.
fn lrc(timed: &[(f64, f64, String, String, Vec<(String, f64, f64)>)]) -> String {
    let at = |s: f64| {
        let cs = (s.max(0.0) * 100.0).round() as u64;
        format!("{:02}:{:02}.{:02}", cs / 6000, cs / 100 % 60, cs % 100)
    };
    timed
        .iter()
        .map(|(a, _, _, text, words)| {
            if words.is_empty() {
                format!("[{}]{}", at(*a), text.replace('\n', " "))
            } else {
                format!("[{}]{}", at(*a), words.iter().map(|(w, s, _)| format!("<{}>{w}", at(*s))).collect::<Vec<_>>().join(" "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn srt(cues: &[(f64, f64, String, String)]) -> String {
    let many = cues.iter().map(|c| &c.2).collect::<std::collections::BTreeSet<_>>().len() > 1;
    cues.iter()
        .enumerate()
        .map(|(i, (a, z, who, text))| {
            let next = cues.get(i + 1).map(|c| c.0);
            let z = match next {
                Some(n) if n < *z && *z - n <= SUBTITLE_OVERLAP_TRIM => n.max(*a),
                _ => *z,
            };
            let line = if many { format!("{who}: {text}") } else { text.clone() };
            format!("{}\n{} --> {}\n{line}\n", i + 1, srt_time(*a), srt_time(z))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Перекрытие соседних субтитров не длиннее этого — следствие сдвига реплики в паузу, а не перебивания: конец
/// предыдущей подрезается до начала следующей, чтобы плеер не показывал две строки.
const SUBTITLE_OVERLAP_TRIM: f64 = 0.5;

/// A file name by a template: each `{key}` takes its value, the result made safe for file systems as `file_stem`.
pub fn fill_name(template: &str, values: &[(&str, &str)]) -> String {
    let sequence = values.iter().find(|(key, _)| *key == "n")
        .and_then(|(_, value)| value.parse::<usize>().ok());
    let mut filled = String::new();
    let mut rest = template;
    while let Some((head, tail)) = rest.split_once('{') {
        let Some((key, next)) = tail.split_once('}') else { break };
        filled.push_str(head);
        if let Some((_, value)) = values.iter().find(|(name, _)| *name == key) {
            filled.push_str(value);
        } else if let Some((width, number)) = sequence_width(key).zip(sequence) {
            filled.push_str(&format!("{number:0width$}"));
        } else {
            filled.push('{');
            filled.push_str(key);
            filled.push('}');
        }
        rest = next;
    }
    filled.push_str(rest);
    file_stem(&filled, None)
}

/// Имя файла экспорта по проекту и главе: без символов, которых не любят файловые системы.
pub fn file_stem(project: &str, chapter: Option<&str>) -> String {
    let raw = match chapter.filter(|c| !c.trim().is_empty()) {
        Some(c) => format!("{project} - {c}"),
        None => project.to_string(),
    };
    let clean: String = raw.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.chars().take(100).collect();
    if clean.trim().is_empty() { "speech".into() } else { clean.trim().trim_end_matches('.').to_string() }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_long_book_is_cut_at_chapters_then_blocks() {
        // 3 h book, chapters at 0, 50, 100, 150 min; parts of at most 2 h cut at the 100 min chapter
        let ch = [0.0, 3000.0, 6000.0, 9000.0];
        let blocks: Vec<f64> = (0..108).map(|k| k as f64 * 100.0).collect();
        assert_eq!(part_cuts(10800.0, 7200.0, &ch, &blocks), vec![6000.0]);
        // no chapters: the last block start within the limit
        assert_eq!(part_cuts(10800.0, 7200.0, &[], &blocks), vec![7200.0]);
        // short enough: one part
        assert!(part_cuts(3000.0, 7200.0, &ch, &blocks).is_empty());
    }

    #[test]
    fn synced_text_is_lrc_with_words_where_timed() {
        let timed = vec![
            (1.5, 3.0, "A".to_string(), "Привет мир".to_string(), vec![("Привет".to_string(), 1.5, 2.0), ("мир".to_string(), 2.1, 2.6)]),
            (65.25, 67.0, "B".to_string(), "Без слов".to_string(), Vec::new()),
        ];
        assert_eq!(lrc(&timed), "[00:01.50]<00:01.50>Привет <00:02.10>мир\n[01:05.25]Без слов");
    }

    use super::*;

    #[test]
    fn a_short_overlap_is_trimmed_and_an_interruption_stays() {
        let cue = |a: f64, z: f64, who: &str| (a, z, who.to_string(), "x".to_string());
        let out = srt(&[cue(0.0, 3.0, "A"), cue(2.88, 5.0, "A"), cue(4.0, 6.0, "B")]);
        assert!(out.contains("00:00:00,000 --> 00:00:02,880"), "{out}");
        assert!(out.contains("00:00:02,880 --> 00:00:05,000"), "a second of overlap is an interruption: {out}");
        assert!((peak_for("mp3", -1.0) + 2.0).abs() < 1e-9 && (peak_for("flac", -1.0) + 1.0).abs() < 1e-9);
    }

    #[test]
    fn export_names_drop_what_file_systems_refuse() {
        assert_eq!(file_stem("Глава: 1/2?", None), "Глава 1 2");
        assert_eq!(file_stem("Книга", Some("Пролог")), "Книга - Пролог");
        assert_eq!(file_stem("  ", None), "speech");
    }

    #[test]
    fn speakers_tracks_take_the_mixs_gain_sample_by_sample_and_add_up_to_it() {
        let a: Vec<f32> = (0..2400).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let b: Vec<f32> = (0..2400).map(|i| if i > 1200 { (i as f32 * 0.11).sin() * 0.5 } else { 0.0 }).collect();
        let before: Vec<f32> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
        let mut after = before.clone();
        after.iter_mut().enumerate().for_each(|(n, s)| *s *= if n < 1500 { 2.0 } else { 0.5 });
        let g = gain_envelope(&before, &after);
        for n in 0..before.len() {
            let sum = a[n] * g[n] + b[n] * g[n];
            assert!((sum - after[n]).abs() < 1e-4, "{n}: {sum} {}", after[n]);
        }
    }

    #[test]
    fn the_lines_table_quotes_what_needs_it_and_times_lines_within_the_part() {
        let cues = [(61.5, 63.25, "Анна".to_string(), "Да, \"конечно\", приходи".to_string()), (64.0, 65.0, "Олег".to_string(), "Иду".to_string())];
        let made = [(61.5, json!({ "block": "b1", "take": 2, "engine": "higgs", "voice": "anna" })), (64.0, json!({ "block": "b2", "take": 1, "engine": "higgs", "voice": "" }))];
        let rows: Vec<_> = cues.iter().zip(made.iter()).collect();
        let chapters = [(0.0, 62.0, "Глава 1".to_string()), (62.0, 70.0, "Глава 2".to_string())];
        let bytes = lines_csv(&rows, &chapters, 60.0).unwrap();
        assert!(bytes.starts_with(b"\xEF\xBB\xBF"));
        let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "n,start,end,chapter,speaker,text,take,engine,voice,block");
        assert_eq!(lines[1], r#"1,00:00:01.500,00:00:03.250,Глава 1,Анна,"Да, ""конечно"", приходи",2,higgs,anna,b1"#);
        assert_eq!(lines[2], "2,00:00:04.000,00:00:05.000,Глава 2,Олег,Иду,1,higgs,,b2");
    }

    #[test]
    fn a_name_template_takes_its_keys_and_refuses_what_it_cannot_name() {
        assert_eq!(name_keys("{n} {project} - {chapter}", &EXPORT_NAME_KEYS).unwrap(), vec!["n", "project", "chapter"]);
        assert!(name_keys("{speaker}", &EXPORT_NAME_KEYS).unwrap_err().contains("{speaker}"));
        assert!(name_keys("{n", &EXPORT_NAME_KEYS).is_err());
        assert!(name_keys("{speaker}_{n}", &crate::speech::naming::CLIP_NAME_KEYS).is_ok());
        assert_eq!(fill_name("{n}. {project}: {chapter}", &[("n", "02"), ("project", "Книга"), ("chapter", "Глава/2?")]), "02. Книга Глава 2");
    }

    #[test]
    fn an_approved_block_exports_although_its_text_changed_since() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let block = Block { id: "a".into(), speaker: "A".into(), text: "Текст.".into(), ..Default::default() };
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block] }];
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a-1.flac"), b"flac!").unwrap();
        // The take was made for other text: its key is not the key of the text as it is now.
        project.chapters[0].blocks[0].takes.push(Take { n: 1, file: "a-1.flac".into(), key: "old-key".into(), bytes: 5, ..Default::default() });
        project.chapters[0].blocks[0].active = Some(1);
        assert_eq!(export_check(&p, "pid", &project)[0]["state"], "stale", "a changed text would be voiced again");
        project.chapters[0].blocks[0].review = "approved".into();
        assert!(export_check(&p, "pid", &project).is_empty(), "the take the person approved is exported whatever the text became");
    }

    #[test]
    fn a_saved_project_reuses_the_keys_of_the_blocks_that_did_not_change() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "First paragraph.\n\nSecond paragraph.", "Narrator");
        let first = project.chapters[0].blocks[0].id.clone();
        let second = project.chapters[0].blocks[1].id.clone();
        let before = keys_cached(&p, &project);
        project.chapters[0].blocks[1].text = "Second paragraph, changed.".into();
        let after = keys_cached(&p, &project);
        assert_eq!(after[&first], before[&first], "an untouched block keeps its key");
        assert_ne!(after[&second], before[&second], "the changed block is counted anew");
        project.settings.params.temperature = 0.7;
        let settings_changed = keys_cached(&p, &project);
        assert_ne!(settings_changed[&first], before[&first], "a changed setting reaches every block");
        project.dictionary.push(crate::text::pron_dict::Entry { find: "First".into(), say: "First!".into(), ..Default::default() });
        let dict_changed = keys_cached(&p, &project);
        assert_ne!(dict_changed[&first], settings_changed[&first], "a changed dictionary reaches the blocks it speaks in");
    }

    #[test]
    fn a_leading_space_counts_again_though_the_trimmed_text_does_not() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "cot", "Narrator");
        project.dictionary.push(crate::text::pron_dict::Entry { kind: "regex".into(), find: "^cot$".into(), say: "cat".into(), ..Default::default() });
        let block = project.chapters[0].blocks[0].id.clone();
        let before = keys_cached(&p, &project);
        // Preparation anchors the rule to the raw text, where the leading space breaks the match; the key alone hashes
        // the trimmed text and would reuse the prepared take of the block without the space.
        project.chapters[0].blocks[0].text = " cot".into();
        assert_eq!(project.chapters[0].blocks[0].text.trim(), "cot", "the key sees no change in the trimmed text");
        let after = keys_cached(&p, &project);
        assert_ne!(after[&block], before[&block], "the raw text preparation reads is part of the cache comparison");
    }

    #[test]
    fn the_key_cache_follows_the_installed_stress_model() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Привет, замок.", "Narrator");
        project.settings.lang = "ru".into();
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        let block = project.chapters[0].blocks[0].id.clone();
        let tiny = keys_cached(&p, &project);
        // RUAccent switches to big_poetry once it is installed; active.json does not change, the prepared text does.
        let big = p.models_root.join("ruaccent/nn/nn_omograph/big_poetry");
        std::fs::create_dir_all(&big).unwrap();
        std::fs::write(big.join("model.onnx"), b"").unwrap();
        std::fs::write(big.join("tokenizer.json"), b"").unwrap();
        let big_poetry = keys_cached(&p, &project);
        assert_ne!(big_poetry[&block], tiny[&block], "the stress model that preparation used is part of the key");
    }

    /// A block explicitly read in another language is not stressed even in a Russian project: automatic stress must not
    /// enter its key, or a take voiced without stress would be invalidated as though stress had shaped it.
    #[test]
    fn auto_stress_in_the_key_follows_the_blocks_own_language() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Привет, замок.", "Narrator");
        project.settings.lang = "ru".into();
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        project.settings.auto_stress = true;
        project.chapters[0].blocks[0].lang = "en".into();
        let block = project.chapters[0].blocks[0].id.clone();
        let stressed = keys(&p, &project);
        project.settings.auto_stress = false;
        let unstressed = keys(&p, &project);
        assert_eq!(stressed[&block], unstressed[&block], "stress is off for a block read in English");
        project.chapters[0].blocks[0].lang.clear();
        let russian = keys(&p, &project);
        project.settings.auto_stress = true;
        assert_ne!(keys(&p, &project)[&block], russian[&block], "the same text in the project's Russian is stressed");
    }

    /// The key a corrected text is written under is the key `keys` computes once the block holds that text: a kept
    /// recording or fragment is not born stale when the correction crosses the stress boundary.
    #[test]
    fn a_text_key_matches_the_blocks_key_once_it_holds_that_text() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Hello world.", "Narrator");
        project.settings.lang = "auto".into();
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        project.settings.auto_stress = true;
        let block = project.chapters[0].blocks[0].clone();
        let corrected = "Привет, мир.";
        let written = key_for_text(&p, &project, &block, corrected);
        project.chapters[0].blocks[0].text = corrected.into();
        assert_eq!(written, keys(&p, &project)[&block.id]);
    }

    #[test]
    fn the_key_cache_forgets_the_project_read_longest_ago_not_the_one_just_read() {
        fn ids(cache: &[(String, KeyCache)]) -> Vec<&str> {
            cache.iter().map(|(id, _)| id.as_str()).collect()
        }
        let entry = || KeyCache { settings: String::new(), entries: String::new(), blocks: std::collections::HashMap::new() };
        let mut cache: Vec<(String, KeyCache)> = Vec::new();
        for n in 0..5 {
            remember_keys(&mut cache, format!("book-{n}"), entry());
        }
        assert_eq!(ids(&cache), ["book-1", "book-2", "book-3", "book-4"], "the fifth project pushes out the one read first, and keeps its own keys");
        remember_keys(&mut cache, "book-1".into(), entry());
        assert_eq!(ids(&cache), ["book-2", "book-3", "book-4", "book-1"], "a project read again becomes the newest answer");
    }

    #[test]
    fn resampling_keeps_the_length_in_time() {
        let x = vec![0.5f32; 48_000];
        assert_eq!(resample_to(x.clone(), 48_000).len(), 24_000);
        assert_eq!(resample_to(x, 24_000).len(), 48_000);
    }

    #[test]
    fn export_check_names_a_changed_take_file_and_a_take_too_long_for_its_cue() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let block = |id: &str| Block { id: id.into(), speaker: "A".into(), text: "Текст.".into(), ..Default::default() };
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block("a"), block("b"), block("c"), block("d")] }];
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        for (i, b) in project.chapters[0].blocks.iter_mut().enumerate() {
            let file = format!("{}-1.flac", b.id);
            std::fs::write(dir.join(&file), b"flac!").unwrap();
            let bytes = match i { 1 => 9, 3 => 0, _ => 5 };
            b.takes.push(Take { n: 1, file, key: keys[&b.id].clone(), bytes, fit_over: i == 2, ..Default::default() });
            b.active = Some(1);
        }
        let states: Vec<(String, String)> = export_check(&p, "pid", &project).iter().map(|x| (x["block"].as_str().unwrap().to_string(), x["state"].as_str().unwrap().to_string())).collect();
        assert_eq!(states, vec![("b".to_string(), "modified".to_string()), ("c".to_string(), "duration".to_string())], "a take of an old project has no size and is not compared");
        std::fs::remove_file(dir.join("a-1.flac")).unwrap();
        assert_eq!(export_check(&p, "pid", &project)[0]["state"], "missing");
    }

    /// A whole book exported as the window exports it with «skip the unvoiced»: `BOOK` — the book's file, `BOOK_WORK` —
    /// an empty folder for its project, cut into blocks as 0.3.5 cut it (scene breaks are blocks); every hundredth
    /// block is left unvoiced, every other block with words gets a take as long as its text read at `BOOK_CHARS_PER_SEC` letters a second (14), times `BOOK_SCALE` (1).
    /// `BOOK_FORMAT` — the export's format (mp3), `BOOK_CHAPTERS` — only the book's first chapters.
    #[test]
    #[ignore]
    fn a_whole_book_exports_with_its_unvoiced_blocks_skipped() {
        let book = std::env::var("BOOK").expect("BOOK");
        let work = PathBuf::from(std::env::var("BOOK_WORK").expect("BOOK_WORK"));
        let rate: f64 = std::env::var("BOOK_CHARS_PER_SEC").ok().and_then(|s| s.parse().ok()).unwrap_or(14.0);
        let scale: f64 = std::env::var("BOOK_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
        let format = std::env::var("BOOK_FORMAT").unwrap_or_else(|_| "mp3".into());
        let p = SpeechPaths { repo_root: work.clone(), workspace: work.join("ws"), voices_dir: work.join("voices"), models_root: work.join("models") };
        let parsed = crate::speech::book_import::parse(&book, &std::fs::read(&book).unwrap()).unwrap();
        let mut project = SpeechProject { name: parsed.title.clone(), ..Default::default() };
        let chapters: usize = std::env::var("BOOK_CHAPTERS").ok().and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
        for c in parsed.chapters.iter().take(chapters) {
            let blocks = sp::split_text_lines(&c.text, "n", None).into_iter().map(|(speaker, text)| Block { id: sp::new_id(), speaker, text, ..Default::default() }).collect();
            project.chapters.push(sp::Chapter { id: sp::new_id(), title: c.title.clone(), blocks });
        }
        let pid = sp::new_id();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut voiced, mut left, mut audio) = (0, 0, 0.0);
        for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
            if crate::audio::qc::normalize(&b.text).is_empty() || (voiced + left) % 100 == 99 {
                left += 1;
                continue;
            }
            let secs = (b.text.chars().filter(|c| c.is_alphanumeric()).count() as f64 / rate * scale).max(0.2);
            let tone: Vec<f32> = (0..(secs * SR as f64) as usize).map(|i| 0.1 * (i as f32 * 0.05).sin()).collect();
            let file = format!("{}-1.flac", b.id);
            crate::audio::wavio::write_mono_f32(&dir.join(&file), &tone, SR).unwrap();
            let bytes = std::fs::metadata(dir.join(&file)).unwrap().len();
            b.takes.push(Take { n: 1, file, key: keys[&b.id].clone(), bytes, duration: secs, ..Default::default() });
            b.active = Some(1);
            voiced += 1;
            audio += secs;
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let states: std::collections::BTreeMap<String, usize> = export_check(&p, &pid, &project).iter().fold(Default::default(), |mut m, x| {
            *m.entry(x["state"].as_str().unwrap_or_default().to_string()).or_default() += 1;
            m
        });
        eprintln!("blocks voiced {voiced}, left as imported {left}, takes {:.2} h; export check: {states:?}", audio / 3600.0);
        let opts = ExportOpts { format, chapter: None, per_block: false, part_minutes: None, per_chapter: false, stems: false, allow_duration: false, allow_unvoiced: true, quality: Default::default() };
        let started = std::time::Instant::now();
        let made = export(&p, &pid, &opts, &|_| {}).unwrap();
        eprintln!("exported in {:.0} s: skipped {}, duration {}, file {}", started.elapsed().as_secs_f64(), made["skipped"], made["duration"], made["file"]);
    }

    /// A take the voicing guard kept with a defect (every attempt had one) is marked with it whatever the project
    /// checks: with no checks on, and after a check that did not raise it.
    #[test]
    fn a_take_kept_with_a_defect_is_marked_for_a_person_to_listen() {
        assert_eq!(marked(None, &[]), None);
        let alone = marked(None, &["runaway".to_string()]).expect("marked with no checks on");
        assert_eq!(alone.issues, ["runaway"]);
        assert!(!alone.ok());
        let clean = crate::audio::qc::Check { passed: true, ..Default::default() };
        assert_eq!(marked(Some(clean), &["clipping".to_string()]).unwrap().issues, ["clipping"]);
        let raised = crate::audio::qc::Check { passed: true, issues: vec!["clipping".into()], ..Default::default() };
        assert_eq!(marked(Some(raised), &["clipping".to_string()]).unwrap().issues, ["clipping"], "named once");
    }

    /// Blocks with no voice for an engine that speaks only library voices are named before voicing starts, with what to
    /// do when the library has no voice; a scene break with nothing to say is not one of them.
    #[test]
    fn blocks_without_a_voice_are_told_before_voicing_with_the_step_to_take() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        let mut project = sp::from_text("Книга", "Первая фраза.\n\n* * *\n\nВторая фраза.", "n");
        project.chapters[0].blocks.push(Block { id: sp::new_id(), speaker: "n".into(), text: "* * *".into(), ..Default::default() });
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let all = wanted(&project, &Scope::default());
        let empty = no_voice(&p, &project, &all).expect("no voice");
        assert!(empty.contains("1 «") && empty.contains("2 «") && !empty.contains("3 «"), "{empty}");
        std::fs::write(p.voices_dir.join("Vera.wav"), b"RIFF").unwrap();
        let some = no_voice(&p, &project, &all).unwrap();
        assert!(some.contains("1 «") && some.contains("2 «"), "{some}");
        assert_ne!(some, empty, "with a voice in the library the step is to choose it, not to add one");
        project.settings.voice = Some("Vera".into());
        assert_eq!(no_voice(&p, &project, &all), None);
    }

    /// An engine not downloaded is told before voicing starts, as the window greys it; a block of pauses alone is
    /// nothing to voice, not an error, and not something to wait for.
    #[test]
    fn what_keeps_voicing_from_starting_is_told_before_it() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        std::fs::create_dir_all(&p.models_root).unwrap();
        let mut project = sp::from_text("Книга", "Первая фраза.", "n");
        project.settings.engine = "higgs".into();
        let all = wanted(&project, &Scope::default());
        let (code, why) = not_ready(&p, &project, &all).expect("Higgs is not downloaded here");
        assert_eq!(code, "model_missing");
        assert!(why.contains("Higgs"), "{why}");
        let pauses = Block { id: sp::new_id(), text: "[pause 2s] [pause 500ms]".into(), ..Default::default() };
        assert!(sp::says_nothing(&pauses.text));
        assert_eq!(sp::status(&pauses, "k"), "skipped");
        project.chapters[0].blocks = vec![pauses];
        assert_eq!(not_ready(&p, &project, &wanted(&project, &Scope::default())), None, "nothing to voice: nothing to be ready for");
    }

    /// A take is checked in the language of its block's text: under «auto» a Russian text is heard in Russian, not in
    /// whatever its sound is guessed to be; a project's or a block's own language stands; a Latin text stays «auto».
    #[test]
    fn a_take_is_checked_in_the_language_of_its_text() {
        let mut project = sp::from_text("Книга", "Проверка сборки. Распознавание после озвучки должно работать.", "n");
        assert_eq!(project.settings.lang, "auto");
        let b = project.chapters[0].blocks[0].clone();
        assert_eq!(take_language(&project, &b), "ru");
        let latin = Block { text: "The check after voicing has to work.".into(), ..Default::default() };
        assert_eq!(take_language(&project, &latin), "auto");
        project.settings.lang = "uk".into();
        assert_eq!(take_language(&project, &b), "uk");
    }

    /// An export that fails while it encodes leaves the file exported before under the same name as it was, and no
    /// piece of its own.
    #[test]
    fn a_failed_export_keeps_the_file_exported_before() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "Первая фраза книги.\n\nВторая фраза книги.", "n");
        let pid = sp::new_id();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let tone: Vec<f32> = (0..SR as usize).map(|i| 0.1 * (i as f32 * 0.05).sin()).collect();
        for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
            let file = format!("{}-1.flac", b.id);
            crate::audio::wavio::write_mono_f32(&dir.join(&file), &tone, SR).unwrap();
            let bytes = std::fs::metadata(dir.join(&file)).unwrap().len();
            b.takes.push(Take { n: 1, file, key: keys[&b.id].clone(), bytes, duration: 1.0, ..Default::default() });
            b.active = Some(1);
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let opts = ExportOpts { format: "mp3".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: false, stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default() };
        let made = export(&p, &pid, &opts, &|_| {}).unwrap();
        let path = PathBuf::from(made["path"].as_str().unwrap());
        let before = std::fs::read(&path).unwrap();
        let broken = ExportOpts { quality: crate::audio::media::Quality { rate: Some(22_050), ..Default::default() }, ..opts };
        assert!(export(&p, &pid, &broken, &|_| {}).is_err(), "MP3 has no 22.05 kHz: the writer fails");
        assert!(std::fs::read(&path).unwrap() == before, "the file exported before is as it was");
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains(".part.")).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// A renamed library voice stays the project's voice and its takes stay voiced; before, the project kept the old
    /// name and voicing failed with «There is no voice named …».
    #[test]
    fn a_renamed_voice_is_followed_by_its_projects_and_their_takes() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        std::fs::write(p.voices_dir.join("Designed voice.wav"), b"RIFF0000WAVE").unwrap();
        let mut project = SpeechProject::default();
        project.settings.voice = Some("Designed voice".into());
        project.cast.insert("A".into(), "Designed voice".into());
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![Block { id: "a".into(), speaker: "A".into(), text: "Текст.".into(), ..Default::default() }] }];
        let before = keys(&p, &project);
        project.chapters[0].blocks[0].takes.push(Take { n: 1, key: before["a"].clone(), voice: "Designed voice".into(), ..Default::default() });
        project.chapters[0].blocks[0].active = Some(1);
        let pid = "0123456789";
        crate::speech::save(&p.workspace, pid, &project).unwrap();

        rename_voice(&p, "Designed voice", "Narrator", || crate::voices::rename(&p.voices_dir, "Designed voice", "Narrator")).unwrap();

        let after = crate::speech::load(&p.workspace, pid).unwrap();
        assert_eq!(after.settings.voice.as_deref(), Some("Narrator"));
        assert_eq!(after.cast["A"], "Narrator");
        let b = &after.chapters[0].blocks[0];
        assert_eq!(b.takes[0].voice, "Narrator");
        assert_eq!(sp::status(b, &keys(&p, &after)["a"]), "ready", "the take made with the old name is still the block's voice");
    }

    #[test]
    fn the_timeline_places_blocks_as_the_export_does_and_names_an_interruption() {
        let block = |id: &str, speaker: &str, pause: Option<i64>, secs: f64| Block {
            id: id.into(),
            speaker: speaker.into(),
            text: "Текст.".into(),
            pause_ms: pause,
            takes: vec![Take { n: 1, duration: secs, ..Default::default() }],
            active: Some(1),
            ..Default::default()
        };
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block("a", "A", Some(-500), 2.0), block("b", "B", Some(300), 2.0), block("c", "B", None, 1.0)] }];
        let rows = timeline(&project);
        let at = |i: usize, k: &str| rows[i][k].as_f64().unwrap();
        assert_eq!((at(0, "start"), at(1, "start"), at(2, "start")), (0.0, 1.5, 3.8));
        assert_eq!(rows[1]["overlap"], json!({ "with": "a", "secs": 0.5 }));
        assert!(rows[2]["overlap"].is_null());
        project.chapters[0].blocks[1].cut_previous = true;
        let rows = timeline(&project);
        assert_eq!((rows[0]["end"].as_f64(), rows[1]["overlap"]["secs"].as_f64()), (Some(1.5), Some(0.5)), "the cut reply ends where the interruption starts");

        let mut mix = vec![1.0f32; 2000];
        cut_tail(&mut mix, 0, &[1.0; 2000], 1000);
        let fade = SR as usize * 30 / 1000;
        assert_eq!((mix[999], mix[1000]), (1.0, 1.0));
        assert!(mix[1000 + fade / 2] > 0.4 && mix[1000 + fade / 2] < 0.6);
        assert!(mix[1000 + fade..].iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn a_written_pause_lengthens_the_timeline_as_it_lengthens_the_export() {
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![Block {
                id: "a".into(),
                speaker: "A".into(),
                text: "Да. [pause 2s] Нет.".into(),
                takes: vec![Take { n: 1, duration: 1.6, tidy: Some(1.6), ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        let end = |project: &SpeechProject| timeline(project)[0]["end"].as_f64().unwrap();
        // an old take stored only the plain tidy length: its abnormal pause was shortened to 0.6 s, the export keeps 2 s
        assert_eq!(end(&project), 3.0);
        // a repaired take has no tidy of its own and its duration already includes the whole pause: nothing is added
        project.chapters[0].blocks[0].takes[0].tidy = None;
        project.chapters[0].blocks[0].takes[0].duration = 3.0;
        assert_eq!(end(&project), 3.0);
        // a pause under the 1.2 s the tidy treats as abnormal was never shortened, so it adds nothing
        project.chapters[0].blocks[0].takes[0].tidy = Some(1.6);
        project.chapters[0].blocks[0].text = "Да. [pause 1s] Нет.".into();
        assert_eq!(end(&project), 1.6);
        // a pause at the edge is edge silence, which both trimmers cut alike: nothing is put back for it either
        project.chapters[0].blocks[0].text = "[pause 2s] Да.".into();
        assert_eq!(end(&project), 1.6);
        // a take fitted to its cue measures the pause after its speed: 2 s at 1.25× is 1.6 s, of which the tidy kept 0.6
        project.chapters[0].blocks[0].text = "Да. [pause 2s] Нет.".into();
        project.chapters[0].blocks[0].takes[0].tidy = Some(1.4);
        project.chapters[0].blocks[0].takes[0].fit_stretch = 1.25;
        assert_eq!(end(&project), 2.4);
        // a take made with the preserving policy carries the length the export uses
        project.chapters[0].blocks[0].takes[0].tidy_pauses = Some(2.3);
        assert_eq!(end(&project), 2.3);
    }

    /// A take is stored as FLAC, which the WAV reader cannot read: the timeline decodes it as the export does instead of
    /// failing; a take that cannot be decoded is still an error, not a silent estimate.
    #[test]
    fn a_legacy_flac_take_is_decoded_before_it_is_measured() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "0123456789";
        let take = takes_dir(&p, pid).join("a-1.flac");
        let samples: Vec<f32> = (0..SR as usize * 5 / 2).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        write_flac(&samples, &take).unwrap();
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![Block {
                id: "a".into(),
                speaker: "A".into(),
                text: "Да. [pause 2s] Нет.".into(),
                takes: vec![Take { n: 1, file: "a-1.flac".into(), duration: 1.6, tidy: Some(1.6), ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        let rows = timeline_for(&p, pid, &project).expect("a FLAC take is decoded, not read as WAV");
        let end = rows[0]["end"].as_f64().unwrap();
        assert!((end - 2.5).abs() < 0.05, "the decoded take is 2.5 s, not the 3.0 s the written pauses estimate: {end}");
        std::fs::write(&take, b"not audio").unwrap();
        let e = timeline_for(&p, pid, &project).unwrap_err();
        assert!(e.contains("a-1.flac"), "a take that cannot be decoded is timeline_failed: {e}");
    }

    /// The timeline is asked for on every edit, so a legacy take is decoded once: its measurement is kept by the audio
    /// it was made from, and a rewritten file is a different audio and is measured again.
    #[test]
    fn a_legacy_take_is_measured_once_while_its_audio_is_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "0123456789";
        let take = takes_dir(&p, pid).join("a-1.flac");
        let samples = |secs: f64| -> Vec<f32> { (0..(SR as f64 * secs) as usize).map(|i| (i as f32 * 0.05).sin() * 0.3).collect() };
        write_flac(&samples(2.5), &take).unwrap();
        let mut project = SpeechProject::default();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![Block {
                id: "a".into(),
                speaker: "A".into(),
                text: "Да. [pause 2s] Нет.".into(),
                takes: vec![Take { n: 1, file: "a-1.flac".into(), duration: 1.6, tidy: Some(1.6), ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        let end = |project: &SpeechProject| timeline_for(&p, pid, project).unwrap()[0]["end"].as_f64().unwrap();
        assert!((end(&project) - 2.5).abs() < 0.05, "the take is decoded and measured");
        // a different length answers for the audio, so only a kept measurement can be its source
        measured_legacy_takes().lock().unwrap_or_else(|e| e.into_inner()).insert(take_audio(&take).unwrap(), 7.25);
        assert_eq!(end(&project), 7.25, "the unchanged take's kept measurement is used, not decoded again");
        // the same path with new audio is not the audio the kept measurement belongs to
        write_flac(&samples(1.25), &take).unwrap();
        assert!((end(&project) - 1.25).abs() < 0.05, "a rewritten take is measured again");
    }

    #[test]
    fn a_text_too_long_for_its_cue_is_spoken_faster_ahead() {
        let block = |id: &str, text: &str, start: f64, end: f64| Block { id: id.into(), speaker: "A".into(), text: text.into(), start: Some(start), end: Some(end), ..Default::default() };
        let mut project = SpeechProject::default();
        project.settings.timeline = true;
        project.settings.lang = "ru".into();
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![block("a", "Да.", 0.0, 2.0), block("b", "Очень длинная реплика, которая никак не помещается в одну секунду эфира.", 2.0, 3.0), block("c", "Нет.", 3.0, 4.0)],
        }];
        assert_eq!(tempo_ahead(&project, &project.chapters[0].blocks[0]), None);
        let faster = tempo_ahead(&project, &project.chapters[0].blocks[1]).expect("too long for one second");
        assert!(faster > 1.0 && faster <= SPEED_MAX, "{faster}");
        project.settings.timeline = false;
        assert_eq!(tempo_ahead(&project, &project.chapters[0].blocks[1]), None, "without cues there is nothing to fit");
    }

    #[test]
    fn loudness_presets_are_the_documented_ones() {
        assert_eq!(loudness("video"), Some((-14.0, -1.0, 11.0)));
        assert_eq!(loudness("acx").map(|l| l.1), Some(-3.0));
        assert_eq!(loudness("off"), None);
    }

    /// A take's audio is read as the words its engine was given, not as what the block's engine says today: a Higgs
    /// take in a block switched to Drama is projected with Higgs, keeping the remark its audio speaks.
    #[test]
    fn a_continuation_transcript_uses_the_engine_the_take_was_voiced_with() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "He said (with a smirk) it was fine.", "n");
        project.settings.lang = "en".into();
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let b = project.chapters[0].blocks[0].clone();
        let entries = dictionary(&p, &project);
        let said = "He said (with a smirk) it was fine.";
        let take = Take { n: 1, text: b.text.clone(), engine: "higgs:q8_0".into(), ..Default::default() };
        assert_eq!(take_transcript(&p, &project, &b, &take, &entries).unwrap(), said);
    }

    /// A Drama take is voiced without the remark in brackets: its projection leaves the remark out even when its block
    /// now speaks with an engine that would keep it.
    #[test]
    fn a_continuation_transcript_leaves_out_a_remark_the_drama_take_does_not_say() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "He said (with a smirk) it was fine.", "n");
        project.settings.lang = "en".into();
        let b = project.chapters[0].blocks[0].clone();
        let entries = dictionary(&p, &project);
        let take = Take { n: 1, text: b.text.clone(), engine: crate::engines::models::DRAMA_TTS.into(), ..Default::default() };
        let said = take_transcript(&p, &project, &b, &take, &entries).unwrap();
        assert_eq!(said, "He said it was fine.");
        assert!(!said.contains("(with a smirk)"), "the cue is not in the take's audio: {said}");
    }

    /// A Drama take voiced before the adapter revision no longer matches its block's key: the remark the adapter now
    /// takes off made another sound, so the take is stale and is voiced again.
    #[test]
    fn a_drama_take_voiced_under_the_old_text_rules_is_stale() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        let mut project = sp::from_text("Книга", "He said (with a smirk) it was fine.", "n");
        project.settings.lang = "en".into();
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let b = project.chapters[0].blocks[0].clone();
        let key = keys(&p, &project).remove(&b.id).unwrap();
        // the key a take carried under the old text rules: the same block, voice and tag, no adapter revision
        let tag = crate::speech::voice_tag(&p.voices_dir, project.voice_of(&b).as_deref());
        let old = sp::synth_key(&project, &b, &tag, &engine_tag(&p, &project, project.engine_of(&b)), ref_limit(&p.models_root), "");
        assert_ne!(old, key, "the adapter revision must reach the key");
        let mut voiced = b.clone();
        voiced.takes.push(Take { n: 1, key: old, ..Default::default() });
        voiced.active = Some(1);
        assert_eq!(sp::status(&voiced, &key), "stale", "a take of the old text rules needs a new render");
        // an engine whose adapter did not change keeps the key it had, and its takes stay ready
        project.settings.engine = "higgs".into();
        let b = project.chapters[0].blocks[0].clone();
        let key = keys(&p, &project).remove(&b.id).unwrap();
        assert_eq!(key, sp::synth_key(&project, &b, &crate::speech::voice_tag(&p.voices_dir, None), &engine_tag(&p, &project, "higgs"), ref_limit(&p.models_root), ""));
    }

    #[test]
    fn a_tail_is_where_the_sound_ends_in_the_kept_part() {
        let take = Take { n: 1, duration: 4.0, cut: Some([0.5, 3.0]), ..Default::default() };
        // the sound was measured from the start of the kept part: 0.8 s into it is 1.3 s of the take
        let kept = crate::audio::flags::Features { speech_end_s: 0.8, ..Default::default() };
        assert!((used_sound_end(&take, Some(&kept)) - 1.3).abs() < 1e-9, "the start of the cut is added to the sound end");
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 0.2 }];
        assert_eq!(
            crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&kept)), 0.0),
            ["tail".to_string()],
            "the sound goes on 1.1 s past the word"
        );
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 1.2 }];
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&kept)), 0.0).is_empty());
        let long = crate::audio::flags::Features { speech_end_s: 2.8, ..Default::default() };
        assert!((used_sound_end(&take, Some(&long)) - 3.0).abs() < 1e-9, "the sound end is not past the cut");
        let whole = Take { cut: None, ..take.clone() };
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&whole, Some(&kept)), 0.0).is_empty(), "тишина после последнего слова — не звук");
        assert_eq!(crate::audio::qc::timing_issues(&words, whole.duration, 0.0), ["tail".to_string()], "старый вызов по длине файла дал бы ложный хвост");
    }

    #[test]
    fn an_empty_want_still_measures_the_sound_when_the_tail_is_judged() {
        let none: Vec<String> = Vec::new();
        assert!(!measures_sound(&none, false), "no flag and no words read the sound");
        assert!(measures_sound(&none, true), "recognition judges the tail by where the sound ends, not by the file end");
        assert!(measures_sound(&["little_speech".into()], false), "a flag is read from the sound");
        let take = Take { duration: 4.0, ..Default::default() };
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 1.1 }];
        let measured = crate::audio::flags::Features { speech_end_s: 1.2, ..Default::default() };
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&measured)), 0.0).is_empty(), "the measured sound ends after the last word");
        assert_eq!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, None), 0.0), ["tail".to_string()], "the file end of an unmeasured take is the false tail");
    }

    #[test]
    fn a_patched_sentence_keeps_the_pause_written_inside_it() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        let text = "Привет [pause 2s] мир. Потом ушли.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let prepared = prepared_text_of(&p, &project, &b, text, false).unwrap();
        assert_eq!(prepared.engine_text, "Привет мир. Потом ушли.", "the engine is not given the pause");
        let check = crate::audio::qc::Check {
            text_checked: true,
            passed: false,
            timed: vec![("привет".into(), 0.0, 0.4), ("был".into(), 0.5, 0.8), ("потом".into(), 1.0, 1.3), ("ушли".into(), 1.3, 1.6)],
            ..Default::default()
        };
        // сверка сравнивала слова движка, а озвучивается заново написанное предложение — с его паузой и без второй
        // подготовки: иначе словарь сработал бы на уже заменённом тексте
        let pauses = stx::written_pause(text);
        let plan = crate::speech::take_fix::plan_from(&prepared.engine_text, text, "ru", &check, 2.0, pauses.max_s, pauses.trailing_s);
        match plan.edits.as_slice() {
            [crate::speech::take_fix::Edit::Revoice { sentence: 0, .. }] => {}
            other => panic!("{other:?}"),
        }
        assert!(plan.sentences[0].contains("[pause 2s]"), "the written sentence voiced again has its pause: {:?}", plan.sentences);
    }

    #[test]
    fn a_dictionary_replacement_is_not_a_missed_word_in_a_repair() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        project.dictionary = vec![crate::text::pron_dict::Entry { id: "e1".into(), find: "Alice".into(), say: "Maria".into(), ..Default::default() }];
        let text = "Hello Alice. Good night.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let source: Vec<String> = crate::speech::text::sentences(&b.text).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let projected: Vec<String> = source.iter().map(|s| prepared_text_of(&p, &project, &b, s, false).unwrap().engine_text).collect();
        assert_eq!(projected[0], "Hello Maria.", "the engine says the rule's word");
        let check = crate::audio::qc::Check {
            text_checked: true,
            passed: true,
            timed: vec![("hello".into(), 0.0, 0.4), ("maria".into(), 0.4, 0.9), ("good".into(), 1.2, 1.5), ("night.".into(), 1.5, 2.0)],
            ..Default::default()
        };
        let plan = crate::speech::take_fix::plan_projected(&b.text, &projected, "en", &check, 2.2, 0.0, 0.0);
        assert!(!plan.whole);
        assert!(plan.edits.is_empty(), "the heard rule's word is not a defect: {:?}", plan.edits);
    }

    #[test]
    fn a_repair_by_sentence_is_whole_when_a_sentence_alone_says_other_words() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        // `^` anchors the rule to the start of what is prepared: inside the block it does not fire, alone it does
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        project.dictionary = vec![crate::text::pron_dict::Entry { id: "e1".into(), kind: "regex".into(), find: "^Cat".into(), say: "Kitten".into(), ..Default::default() }];
        let text = "Hello there. Cat slept. Dog barked.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let whole = prepared_text_of(&p, &project, &b, text, false).unwrap().engine_text;
        assert_eq!(whole, "Hello there. Cat slept. Dog barked.", "the rule is anchored to the block's start and does not fire inside it");
        let source: Vec<String> = crate::speech::text::sentences(&b.text).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let projected: Vec<String> = source.iter().map(|s| prepared_text_of(&p, &project, &b, s, false).unwrap().engine_text).collect();
        assert_eq!(projected[1], "Kitten slept.", "alone, the sentence starts where the rule looks");
        assert!(!sentence_projections_add_up(&projected, &whole));
        // a pause after the last sentence projects to an empty sentence: its space is not a different projection
        assert!(sentence_projections_add_up(&["Hello there.".into(), "Good night.".into(), String::new()], "Hello there. Good night."));
        // only a plan that voices a sentence again depends on those words: a cut of the existing sound is kept
        assert!(
            !projection_mismatch_needs_whole(&projected, &whole, &[crate::speech::take_fix::Edit::Cut { from: 1.0, to: 2.0 }]),
            "a cut-only plan does not depend on the sentence projection"
        );
        assert!(projection_mismatch_needs_whole(
            &projected,
            &whole,
            &[crate::speech::take_fix::Edit::Revoice { sentence: 1, from: 1.0, to: 2.0 }]
        ));
    }

    #[test]
    fn rechecking_existing_audio_does_not_need_the_stress_model() {
        let root = tempfile::tempdir().unwrap();
        // no RUAccent under models_root: it was removed since the take was voiced
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.lang = "ru".into();
        project.settings.auto_stress = true;
        let b = Block { id: "b".into(), text: "Привет, мир.".into(), ..Default::default() };
        assert_eq!(engine_text_of(&p, &project, &b, &b.text).unwrap(), "Привет, мир.", "the words are read without the stress model");
    }

    #[test]
    fn an_english_block_under_auto_is_checked_without_its_engine_stress_mark() {
        // Supertonic reads `c+at` as `cát`: the check projection drops the mark the engine would be given, and recognition
        // saying `cat` is then no substitution — under «auto» there is no language that could make the mark a letter
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.lang = "auto".into();
        project.settings.auto_stress = false;
        project.settings.engine = crate::engines::supertonic::ENGINE.into();
        let b = Block { id: "b".into(), text: "c+at the cat".into(), ..Default::default() };
        let expected = engine_text_of(&p, &project, &b, &b.text).unwrap();
        assert_eq!(expected, "cat the cat", "the checked words carry no acute the engine alone would take");
        let checked = crate::audio::qc::check(&expected, "cat the cat", "normal", "auto");
        assert!(checked.passed && checked.wer == 0.0, "{checked:?}");
    }

    #[test]
    fn a_cloud_request_says_what_the_recognition_verdict_expects() {
        // a direction note is not speech: the adapter drops it from the request and from the expected words alike
        assert_eq!(cloud_say("[speaking softly] Hello.", "en", "openrouter"), "Hello.");
        // a local engine's expression tag is not sent to a provider that has no tags of its own
        assert_eq!(cloud_say("<|emotion:awe|>Hello.", "en", "google"), "Hello.");
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        project.settings.engine = "openrouter".into();
        let text = "[speaking softly] <|emotion:awe|>Hello there. [pause 1s] Dog barked.";
        let b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        let prepared = prepared_text_of(&p, &project, &b, text, false).unwrap();
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(&b));
        let sent: Vec<String> = stx::pieces(&prepared.text)
            .into_iter()
            .filter_map(|piece| match piece {
                Piece::Say(text) => Some(cloud_say(&text, &lang, project.engine_of(&b))),
                _ => None,
            })
            .filter(|say| !say.trim().is_empty())
            .collect();
        assert_eq!(sent.join(" "), prepared.engine_text, "the request and the check are built through the same adapter");
    }

    #[test]
    fn a_repair_records_the_inserted_silence_its_patch_still_carries() {
        let pauses = stx::written_pause("Привет [pause 5s]");
        let old = Take { n: 1, duration: 10.0, text: "Привет [pause 5s]".into(), ..Default::default() };
        // a tail cut takes the written end pause down to the margin it keeps
        let cut = [crate::speech::take_fix::Edit::Cut { from: 7.0, to: 10.0 }];
        assert!((surviving_inserted(&old, pauses, &cut) - crate::speech::take_fix::KEEP).abs() < 1e-9);
        // a sentence voiced again keeps the pauses of its own text, the trailing pause included
        let revoice = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: 0.0, to: 10.0 }];
        assert!((surviving_inserted(&old, pauses, &revoice) - 5.0).abs() < 1e-9);
        // a tail cut takes no pause elsewhere in the take
        let internal = stx::written_pause("Раз [pause 3s] два");
        let short = Take { n: 2, duration: 8.0, text: "Раз [pause 3s] два".into(), ..Default::default() };
        let tail = [crate::speech::take_fix::Edit::Cut { from: 7.0, to: 8.0 }];
        assert!((surviving_inserted(&short, internal, &tail) - 3.0).abs() < 1e-9);
        // a gap cut takes the pause in the gap it joins
        let gap = [crate::speech::take_fix::Edit::Cut { from: 1.0, to: 5.5 }];
        assert_eq!(surviving_inserted(&short, internal, &gap), 0.0);
        // a later repair keeps the predecessor's deductions for the regions it does not touch
        let repaired = Take { n: 5, duration: 8.0, text: "Раз [pause 3s] два".into(), inserted_silence: Some(0.0), ..Default::default() };
        let voiced_again = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: 0.0, to: 3.0 }];
        assert_eq!(surviving_inserted(&repaired, internal, &voiced_again), 0.0);
        assert_eq!(surviving_inserted(&repaired, internal, &tail), 0.0);
        // a take that recorded its own inserted silence tells the check that, not what its text asks for
        let recorded = Take { n: 3, cut: None, inserted_silence: Some(0.5), ..Default::default() };
        assert_eq!(retained_pause(&recorded, pauses), 0.5);
        // trimming a patched take afterwards must not bring the source text's paces back
        let trimmed_patch = Take { n: 4, cut: Some([0.1, 2.7]), inserted_silence: Some(0.0), ..Default::default() };
        assert_eq!(retained_pause(&trimmed_patch, pauses), 0.0);
    }

    #[test]
    fn an_ellipsis_asks_for_no_inserted_silence_to_subtract() {
        // an ellipsis asks for a pause in the timing checks but writes no silence: a take's own count is zero
        let pauses = stx::written_pause("Было... тихо... было... тихо.");
        assert_eq!(pauses.inserted_s, 0.0);
        let old = Take { n: 1, text: "Было... тихо... было... тихо.".into(), ..Default::default() };
        assert_eq!(surviving_inserted(&old, pauses, &[]), 0.0);
        assert_eq!(retained_pause(&old, pauses), 0.0);
    }

    #[test]
    fn a_repaired_take_is_not_charged_for_pauses_its_audio_lost() {
        // the text still asks for the pause, the patch's record says its audio does not carry it
        let patch = Take { text: "Раз [pause 3s] два".into(), inserted_silence: Some(0.0), ..Default::default() };
        let pauses = checked_pauses(&patch, &patch.text);
        assert_eq!((pauses.inserted_s, pauses.inserted_inner_s), (0.0, 0.0));
        assert_eq!(retained_pause(&patch, stx::written_pause(&patch.text)), 0.0);
        // an untouched take keeps its text's pauses
        let untouched = Take { text: "Раз [pause 3s] два".into(), inserted_silence: Some(3.0), ..Default::default() };
        assert_eq!(checked_pauses(&untouched, &untouched.text).inserted_inner_s, 3.0);
    }

    #[test]
    fn a_repaired_take_teaches_the_pace_of_the_sound_it_carries() {
        // five patches still carry [pause 3s] in their text but recorded that their sound carries none: their pace must be
        // the words' own, not 0.1 s of words for a 2 s take
        let mut project = SpeechProject { name: "t".into(), ..Default::default() };
        let mut chapter = crate::speech::project::Chapter { id: "c".into(), title: String::new(), blocks: Vec::new(), ..Default::default() };
        for n in 0..5 {
            let take = Take {
                n: 1,
                text: "Раз [pause 3s] два".into(),
                inserted_silence: Some(0.0),
                qc: Some(crate::audio::qc::Check { speech_secs: Some(2.0), syllables: Some(8), ..Default::default() }),
                ..Default::default()
            };
            chapter.blocks.push(crate::speech::project::Block { id: format!("b{n}"), text: "Раз [pause 3s] два".into(), takes: vec![take], ..Default::default() });
        }
        project.chapters.push(chapter);
        let norm = voice_norm(&project, None);
        assert!((norm.secs_per_syllable.unwrap() - 0.25).abs() < 1e-9, "{norm:?}");
    }

    #[test]
    fn a_trimmed_take_is_not_charged_for_the_pause_the_cut_removed() {
        let pauses = stx::written_pause("Спокойной ночи. [pause 5s]");
        let whole = Take { n: 1, ..Default::default() };
        assert_eq!(retained_pause(&whole, pauses), 5.0, "the whole take carries the written pause");
        let trimmed = Take { n: 1, cut: Some([0.0, 1.4]), ..Default::default() };
        assert_eq!(retained_pause(&trimmed, pauses), 0.0, "the cut took the written pause away: the kept sound is not charged for it");
        let inner = stx::written_pause("Спокойной ночи. [pause 5s] И снова ночь.");
        let trimmed = Take { n: 1, cut: Some([0.5, 4.0]), ..Default::default() };
        assert_eq!(retained_pause(&trimmed, inner), 5.0, "a pause between the phrases stays in the kept part");
    }

    #[test]
    fn the_voice_pace_baseline_leaves_written_pauses_out() {
        let text = "Раз [pause 3s] два.";
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        let mut b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        for n in 1..=5 {
            // проверка мерила длину речи вместе с заказанной паузой: 2 с слов и 3 с тишины на 8 слогов
            b.takes.push(Take { n, text: text.into(), qc: Some(crate::audio::qc::Check { speech_secs: Some(5.0), syllables: Some(8), ..Default::default() }), ..Default::default() });
        }
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![b] }];
        let rate = voice_norm(&project, None).secs_per_syllable.expect("the voice has a pace");
        assert!((rate - 0.25).abs() < 1e-9, "the written 3 s of silence is not part of the words' pace: {rate}");
    }

    #[test]
    fn the_voice_pace_baseline_does_not_subtract_an_ellipsis_allowance() {
        // an ellipsis asks for a pause in the checks but writes no silence in the sound: subtracting its 0.8 s allowance
        // from five takes with three ellipses each would teach a ten-times faster voice
        let text = "Ну... да... и... всё.";
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        let mut b = Block { id: "b".into(), text: text.into(), ..Default::default() };
        for n in 1..=5 {
            b.takes.push(Take { n, text: text.into(), qc: Some(crate::audio::qc::Check { speech_secs: Some(2.0), syllables: Some(8), ..Default::default() }), ..Default::default() });
        }
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![b] }];
        let rate = voice_norm(&project, None).secs_per_syllable.expect("the voice has a pace");
        assert!((rate - 0.25).abs() < 1e-9, "an ellipsis writes no silence to subtract: {rate}");
    }

    #[test]
    fn a_stale_take_keeps_its_verdict_and_is_not_judged() {
        let mut b = Block { id: "b".into(), text: "Привет.".into(), ..Default::default() };
        b.takes.push(Take { n: 1, key: "old".into(), qc: Some(crate::audio::qc::Check::default()), ..Default::default() });
        b.takes.push(Take { n: 2, key: "new".into(), ..Default::default() });
        let judged: Vec<u32> = judged_takes(&b, &[1, 2], "new").map(|t| t.n).collect();
        assert_eq!(judged, [2], "only the take voiced from the current text is judged");
        assert!(b.takes[0].qc.is_some(), "the stale take keeps the verdict it got");
    }
}
