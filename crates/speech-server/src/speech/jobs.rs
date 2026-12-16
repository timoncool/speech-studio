//! Задачи Speech: синтез блоков и экспорт. Синтез перечитывает проект перед каждым блоком и пишет дубль сразу —
//! правки окна и агента во время озвучки не теряются, а окно видит блоки готовыми по одному. Сырой выход модели —
//! FLAC в `takes/`. Экспорт склеивает выбранные дубли с паузами (отрицательная — перекрытие), ставит громкость
//! пресета в два прохода и кодирует в нужный формат; блоки без звука или устаревшие экспорт не пропускает.

pub(super) mod alignment;

use super::naming::{name_keys, sequence_width, EXPORT_NAME_KEYS};

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::speech::{project as sp, text as stx};
use crate::speech::project::{Block, SpeechProject, Take};
use crate::speech::text::Piece;
use crate::speech::take_fix;
use crate::engines::tts_host;
use super::preparation::{self, opts as prep_opts, VoiceTags};
use crate::text::pron_dict::{self, Compiled};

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
    } else if engine == crate::engines::voxcpm::ENGINE {
        tts_host::voxcpm(&p.repo_root, &p.models_root)?;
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
    match crate::engines::models::higgs_source(&p.models_root) {
        Ok((_, key)) => key,
        Err(_) => "custom-unavailable".to_string(),
    }
}

struct RenderModels {
    higgs: Option<String>,
    qwen: Option<String>,
    vox: Option<String>,
}

impl RenderModels {
    fn capture(p: &SpeechPaths, engines: &[&str]) -> Self {
        Self {
            higgs: engines.contains(&"higgs").then(|| higgs_quant(p)),
            qwen: engines.iter().any(|id| crate::engines::qwen_tts::is_engine(id))
                .then(|| crate::engines::models::qwen_quant(&p.models_root)),
            vox: engines.contains(&crate::engines::voxcpm::ENGINE)
                .then(|| crate::engines::models::voxcpm_lora_sig(&p.models_root)),
        }
    }

    fn tag(&self, engine: &str) -> Option<String> {
        if engine == "higgs" {
            self.higgs.as_ref().map(|id| format!("{engine}:{id}"))
        } else if crate::engines::qwen_tts::is_engine(engine) {
            self.qwen.as_ref().map(|id| format!("{engine}:{id}"))
        } else if engine == crate::engines::voxcpm::ENGINE {
            self.vox.as_ref().map(|id| format!("{engine}:q8_0:{id}"))
        } else {
            None
        }
    }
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
    keys_with_voice_tag(p, project, preparation::voice_tags)
}

pub(super) fn keys_with_voice_tag(
    p: &SpeechPaths,
    project: &SpeechProject,
    voice_tag: impl Fn(&Path, Option<&str>) -> VoiceTags,
) -> BTreeMap<String, String> {
    let entries = dictionary(p, project);
    keys_for_blocks(p, project, project.blocks(), &pron_dict::compiled(&entries), voice_tag, true)
}

pub(super) fn keys_with_portable_voice_tag(
    p: &SpeechPaths,
    project: &SpeechProject,
    voice_tag: impl Fn(&Path, Option<&str>) -> VoiceTags,
) -> BTreeMap<String, String> {
    let entries = dictionary(p, project);
    keys_for_blocks(p, project, project.blocks(), &pron_dict::compiled(&entries), voice_tag, false)
}

pub(super) fn keys_for_listing(
    p: &SpeechPaths,
    project: &SpeechProject,
    global: &[crate::text::pron_dict::Entry],
) -> BTreeMap<String, String> {
    let mut blocks = project.blocks().filter(|b| !b.hidden && b.review != "approved" && b.active.is_some()).peekable();
    if blocks.peek().is_none() {
        return BTreeMap::new();
    }
    if project.dictionary.is_empty() {
        keys_for_blocks(p, project, blocks, &pron_dict::compiled(global), preparation::voice_tags, true)
    } else {
        let mut entries = project.dictionary.clone();
        entries.extend_from_slice(global);
        keys_for_blocks(p, project, blocks, &pron_dict::compiled(&entries), preparation::voice_tags, true)
    }
}

fn keys_for_blocks<'a>(
    p: &SpeechPaths,
    project: &SpeechProject,
    blocks: impl Iterator<Item = &'a Block>,
    compiled: &Compiled,
    voice_tag: impl Fn(&Path, Option<&str>) -> VoiceTags,
    check_links: bool,
) -> BTreeMap<String, String> {
    let sources = sp::continuation_index(project);
    let source = |b: &Block| sources.get(b.id.as_str()).copied();
    let mut key = key_calculator(p, project, compiled, voice_tag, None);
    blocks.map(|b| {
        let value = if check_links { key_with_current_source(b, source, &mut key) } else { key(b, source(b)) };
        (b.id.clone(), value)
    }).collect()
}

fn key_with_current_source<'a>(
    block: &Block,
    source_of: impl Fn(&Block) -> Option<(&'a Block, &'a Take)>,
    key: &mut impl FnMut(&Block, Option<(&'a Block, &'a Take)>) -> String,
) -> String {
    let source = source_of(block).filter(|(left, take)| !block.match_previous || take.key == key(left, source_of(left)));
    key(block, source)
}

pub(super) fn block_key(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<String, String> {
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    Ok(block_key_with(p, project, b, &compiled))
}

fn block_key_with(p: &SpeechPaths, project: &SpeechProject, b: &Block, compiled: &Compiled) -> String {
    block_key_at(p, project, b, compiled, None)
}

fn block_key_at(p: &SpeechPaths, project: &SpeechProject, b: &Block, compiled: &Compiled, models: Option<&RenderModels>) -> String {
    let mut key = key_calculator(p, project, compiled, preparation::voice_tags, models);
    key_with_current_source(b, |b| sp::continuation_source(project, b), &mut key)
}

fn current_key(p: &SpeechPaths, project: &SpeechProject, id: &str) -> Result<String, String> {
    let b = project.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    block_key(p, project, b)
}

fn key_calculator<'a>(
    p: &'a SpeechPaths,
    project: &'a SpeechProject,
    compiled: &'a Compiled,
    voice_tag: impl Fn(&Path, Option<&str>) -> VoiceTags + 'a,
    models: Option<&'a RenderModels>,
) -> impl FnMut(&Block, Option<(&Block, &Take)>) -> String + 'a {
    let limit = ref_limit(&p.models_root);
    let stress_model = crate::engines::stress::omograph_model(&p.models_root);
    let mut tags: BTreeMap<(String, Option<String>), VoiceTags> = BTreeMap::new();
    let mut engines = BTreeMap::new();
    move |b, source| {
        let voice = project.voice_of(b);
        let own = project.engine_of(b);
        let (engine, cloud_voice) = engines.entry(own.to_string()).or_insert_with(|| {
            models.and_then(|m| m.tag(own)).map_or_else(|| engine_identity(p, project, own), |tag| (tag, None))
        });
        let tag = tags.entry((own.to_string(), voice.clone())).or_insert_with(|| match preset_of(own, voice.as_deref()) {
            Some(preset) => VoiceTags::exact(format!("preset:{preset}")),
            None => voice_tag(&p.voices_dir, voice.as_deref()),
        });
        let opts = prep_opts(p, project, project.lang_of(b), own, cloud_voice.as_deref().or(voice.as_deref()), &[], project.settings.auto_stress);
        let prep = preparation::batch_fingerprint(&b.text, &opts, compiled, &stress_model);
        compatible_key(project, b, tag, engine, limit, &prep, &opts, source, compiled)
    }
}

fn compatible_key(
    project: &SpeechProject,
    block: &Block,
    tags: &VoiceTags,
    engine: &str,
    limit: f64,
    prep: &str,
    opts: &preparation::Opts<'_>,
    source: Option<(&Block, &Take)>,
    compiled: &crate::text::pron_dict::Compiled,
) -> String {
    let key = |tag: &str, v1| sp::indexed_key(project, block, tag, engine, limit, prep, source, v1, tags.portable);
    let current = key(&tags.current, false);
    let Some(take) = block.active.and_then(|n| block.takes.iter().find(|take| take.n == n)) else { return current };
    if take.key == current {
        return current;
    }
    // Older voices were identified by size and whole seconds. Only use that spelling
    // when the full key matches and the reference predates the take.
    let seconds = tags.seconds.as_ref().filter(|(_, stamp)| take.created > *stamp);
    if seconds.is_some_and(|(tag, _)| take.key == key(tag, false)) {
        return take.key.clone();
    }
    if !take.spoken.trim().is_empty()
        && (take.key == key(&tags.current, true) || seconds.is_some_and(|(tag, _)| take.key == key(tag, true)))
        && preparation::prepare_compiled(&block.text, opts, compiled)
            .is_ok_and(|prepared| stx::visible(&prepared.engine_text) == take.spoken)
    {
        return take.key.clone();
    }
    current
}

struct KeyCache {
    settings: String,
    entries: u64,
    blocks: std::sync::Arc<std::collections::HashMap<String, (String, String)>>,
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
    cache.retain(|(key, _)| *key != id);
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
    if project.settings.continuation || project.blocks().any(|b| b.match_previous) {
        return keys(p, project);
    }
    let limit = ref_limit(&p.models_root);
    let entries = dictionary(p, project);
    let selection = serde_json::to_string(&crate::engines::models::load_selection(&p.models_root)).unwrap_or_default();
    // RUAccent picks tiny2 or big_poetry by what is installed, not by active.json: that choice is in the preparation
    // fingerprint of a Russian block, so a download or a removal has to invalidate the cached keys too.
    let stress_model = crate::engines::stress::omograph_model(&p.models_root);
    let settings_sig = format!("{selection}\u{1f}{stress_model}\u{1f}{}", serde_json::to_string(&project.settings).unwrap_or_default());
    let compiled = crate::text::pron_dict::compiled(&entries);
    let entries_sig = compiled.content_key();
    let id = format!("{}|{}|{}|{}", p.workspace.display(), project.kind, project.created, project.name);
    let known = {
        let cache = keys_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.iter().find(|(key, entry)| *key == id && entry.settings == settings_sig && entry.entries == entries_sig)
            .map(|(_, entry)| entry.blocks.clone())
    };
    let mut tags: BTreeMap<(String, Option<String>), VoiceTags> = BTreeMap::new();
    let mut engines = BTreeMap::new();
    let mut out = BTreeMap::new();
    let mut stored = std::collections::HashMap::with_capacity(project.blocks().count());
    for b in project.blocks() {
        let voice = project.voice_of(b);
        let own = project.engine_of(b);
        let (engine, cloud_voice) = engines.entry(own.to_string()).or_insert_with(|| engine_identity(p, project, own));
        let tag = tags
            .entry((own.to_string(), voice.clone()))
            .or_insert_with(|| match preset_of(own, voice.as_deref()) {
                Some(preset) => VoiceTags::exact(format!("preset:{preset}")),
                None => preparation::voice_tags(&p.voices_dir, voice.as_deref()),
            });
        // The key without what preparation adds: cheap, and it says whether the block's sound inputs changed at all.
        // The raw text joins it: preparation matches the dictionary rules against the untrimmed text, so a leading space
        // can change what is spoken while the trimmed text the key hashes stays the same.
        let active_signature = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).map_or_else(String::new, |take| format!("{}:{}:{}:{}", take.n, take.created, take.key, take.spoken));
        let inputs = format!("{}\u{1f}{}\u{1f}{active_signature}", sp::synth_key(project, b, &tag.current, engine, limit, ""), b.text);
        let key = match known.as_ref().and_then(|blocks| blocks.get(&b.id)) {
            Some((before, key)) if *before == inputs => key.clone(),
            _ => {
                let opts = prep_opts(p, project, project.lang_of(b), own, cloud_voice.as_deref().or(voice.as_deref()), &entries, project.settings.auto_stress);
                let prep = preparation::batch_fingerprint(&b.text, &opts, &compiled, &stress_model);
                compatible_key(project, b, tag, engine, limit, &prep, &opts, None, &compiled)
            }
        };
        stored.insert(b.id.clone(), (inputs, key.clone()));
        out.insert(b.id.clone(), key);
    }
    let mut cache = keys_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    remember_keys(&mut cache, id, KeyCache { settings: settings_sig, entries: entries_sig, blocks: stored.into() });
    out
}

/// The key `keys` gives block `b` if its text were `text`: the voice, direction, engine, params and preparation of the
/// project as they are. A take written before the corrected text is in the project can carry the key naming that text.
pub(crate) fn key_for_text(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str) -> String {
    let mut probe = b.clone();
    probe.text = text.to_string();
    let entries = dictionary(p, project);
    block_key_with(p, project, &probe, &pron_dict::compiled(&entries))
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
            let mut after = keys(p, project);
            for linked in [false, true] {
                if linked {
                    if !project.blocks().any(|b| b.match_previous) { break; }
                    after = keys(p, project);
                }
                for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()).filter(|b| b.match_previous == linked) {
                    if let (Some(old), Some(new)) = (before.get(&b.id), after.get(&b.id)) {
                        b.takes.iter_mut().filter(|t| &t.key == old).for_each(|t| t.key = new.clone());
                    }
                }
            }
        })?;
    }
    Ok(())
}

/// Что за движок и модель озвучивают блок — часть ключа дубля.
pub(crate) fn engine_tag(p: &SpeechPaths, project: &SpeechProject, engine: &str) -> String {
    engine_identity(p, project, engine).0
}

// The provider voice selects dictionary rules independently of the local cast.
fn engine_identity(p: &SpeechPaths, project: &SpeechProject, engine: &str) -> (String, Option<String>) {
    if engine == "openrouter" {
        let (m, v) = crate::app::voice_synthesis::model_and_voice(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice).unwrap_or_default();
        return (format!("openrouter:{m}:{v}"), Some(v));
    } else if engine == "google" {
        let g = crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice);
        return g.map(|g| (format!("google:{}:{}", g.model, g.voice), Some(g.voice))).unwrap_or_else(|_| ("google".into(), None));
    } else if matches!(engine, "fal" | "runware") {
        let values = serde_json::to_string(&project.settings.cloud_values).unwrap_or_default();
        let tag = format!("{}:{}:{}", engine, project.settings.cloud_model, &blake3::hash(values.as_bytes()).to_hex()[..10]);
        return (tag, Some(cloud_value_voice(project).into()));
    }
    let tag = if engine == crate::engines::models::DRAMA_TTS {
        crate::engines::models::DRAMA_TTS.to_string()
    } else if engine == crate::engines::supertonic::ENGINE {
        format!("{}:int8", crate::engines::supertonic::ENGINE)
    } else if engine == crate::engines::audio8::ENGINE {
        format!("{}:q8_0", crate::engines::audio8::ENGINE)
    } else if engine == crate::engines::voxcpm::ENGINE {
        format!("{}:q8_0:{}", engine, crate::engines::models::voxcpm_lora_sig(&p.models_root))
    } else if crate::engines::qwen_tts::is_engine(&engine) {
        format!("{}:{}", engine, crate::engines::models::qwen_quant(&p.models_root))
    } else {
        format!("higgs:{}", higgs_quant(p))
    };
    (tag, None)
}

fn cloud_value_voice(project: &SpeechProject) -> &str {
    project.settings.cloud_values.iter().find(|(k, _)| k.to_lowercase().contains("voice")).and_then(|(_, v)| v.as_str()).unwrap_or_default()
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
fn synth_block_cloud(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, compiled: &Compiled, spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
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
        let voice = cloud_value_voice(project).to_string();
        (model, voice)
    };
    let stress = project.settings.auto_stress && crate::engines::stress::is_russian(&b.text, project.lang_of(b));
    let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
    let (text, spoken, ignored) = match spoken {
        Some(text) => (text.to_string(), stx::visible(&cloud_say(text, &lang, project.engine_of(b))), Value::Null),
        None => {
            let prepared = preparation::prepare_compiled(&b.text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), Some(voice.as_str()), &[], stress), compiled).map_err(|e| t!("stress-failed", detail = e))?;
            let spoken = stx::visible(&prepared.engine_text);
            (prepared.text, spoken, json!(prepared.ignored))
        }
    };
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
        if crate::text::markup::has_explicit_pause(&text) {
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
        spoken,
        direction: b.direction.clone(),
        // the pauses this synthesis inserted between the phrases: its sound carries them, and the check subtracts them -
        // scaled with the sound when cue fitting retimed the whole waveform
        inserted_silence: Some(inserted_pauses_after_fit(&text, fitted.stretch).0),
        inserted_silence_inner: Some(inserted_pauses_after_fit(&text, fitted.stretch).1),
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
    Ok((fitted.samples, ignored, take))
}

pub(super) fn next_take_number(block: &Block) -> Result<u32, String> {
    block.takes.iter().map(|t| t.n).max().unwrap_or(0).checked_add(1).ok_or_else(|| t!("speech-take-limit"))
}

fn should_render(project: &SpeechProject, b: &Block, key: &str, scope: &Scope) -> bool {
    match sp::status(project, b, key) {
        "skipped" => false,
        "ready" => scope.force && (b.review != "approved" || scope.ids.is_some()),
        _ => true,
    }
}

/// Gemini: фразы всех блоков задачи, которые будут озвучены, заранее в кэш — обычными запросами в несколько потоков
/// или пачкой, по режиму; синтез блоков берёт звук оттуда. Фразы собираются тем же разбором, что и в
/// `synth_block_cloud`, с номерами дублей, которые получат блоки (`takes` на блок при нескольких дублях).
fn google_prefetch(p: &SpeechPaths, pid: &str, ids: &HashSet<&String>, scope: &Scope, takes: u32, progress: &dyn Fn(Value)) -> Result<(), String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let g = crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?;
    let phrases = google_phrases(p, &project, ids, scope, takes, &g.voice)?;
    if phrases.is_empty() {
        return Ok(());
    }
    crate::jobs::check_cancelled()?;
    crate::app::google::prefetch(&p.repo_root, &p.models_root, &p.workspace.join(pid), pid, &g, &phrases, progress).map(|_| ())
}

fn google_phrases(p: &SpeechPaths, project: &SpeechProject, ids: &HashSet<&String>, scope: &Scope, takes: u32, voice: &str) -> Result<Vec<crate::app::google::Want>, String> {
    pron_dict::validate(&project.dictionary)?;
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    let sources = sp::continuation_index(project);
    let mut key_for = key_calculator(p, project, &compiled, preparation::voice_tags, None);
    let mut phrases = Vec::new();
    for b in project.blocks().filter(|b| ids.contains(&b.id) && project.engine_of(b) == "google") {
        let key = key_for(b, sources.get(b.id.as_str()).copied());
        if !should_render(project, b, &key, scope) {
            continue;
        }
        let stress = sp::stress_applies(project, b, &b.text);
        let opts = prep_opts(p, project, project.lang_of(b), project.engine_of(b), Some(voice), &[], stress);
        let prepared = preparation::prepare_compiled(&b.text, &opts, &compiled).map_err(|e| t!("stress-failed", detail = e))?;
        let lang = crate::text::prep::block_lang(&b.text, project.lang_of(b));
        let first = next_take_number(b)?;
        let last = first.checked_add(takes.saturating_sub(1)).ok_or_else(|| t!("speech-take-limit"))?;
        for piece in stx::pieces(&prepared.text) {
            if let Piece::Say(text) = piece {
                let say = cloud_say(&text, &lang, project.engine_of(b));
                if !say.trim().is_empty() {
                    for n in first..=last {
                        phrases.push(crate::app::google::Want { text: say.clone(), style: b.direction.trim().to_string(), n });
                    }
                }
            }
        }
    }
    Ok(phrases)
}

/// `spoken` — the prepared text to voice instead of the block's own preparation (a fragment's phrase prepared with its
/// block's context); `None` prepares the block as it is.
fn synth_block(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>, models: Option<&RenderModels>) -> Result<(Vec<f32>, Value, Take), String> {
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    synth_block_input(p, pid, project, b, n, &compiled, spoken, None, models)
}

fn synth_block_input(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, compiled: &Compiled, spoken: Option<&str>, matching: Option<&alignment::Reference>, models: Option<&RenderModels>) -> Result<(Vec<f32>, Value, Take), String> {
    let linked = (b.match_previous && matching.is_none()).then(|| alignment::linked(p, pid, project, b)).transpose()?;
    let matching = matching.or(linked.as_ref());
    let own = project.engine_of(b);
    if crate::engines::is_cloud(own) {
        return synth_block_cloud(p, pid, project, b, n, compiled, spoken);
    }
    let captured;
    let models = match models {
        Some(snapshot) => snapshot,
        None => {
            captured = RenderModels::capture(p, &[own]);
            &captured
        }
    };
    let drama = own == crate::engines::models::DRAMA_TTS;
    let manifest = crate::engines::get(own);
    let presets: Vec<&str> = manifest.as_ref().map(|m| m.presets.iter().map(|p| p.id).collect()).unwrap_or_default();
    let voice = project.voice_of(b);
    let own_ref_file = b.own_ref.as_ref().filter(|r| !r.file.is_empty());
    if lacks_a_voice(own, voice.as_deref(), own_ref_file.is_some()) {
        return Err(if own == crate::engines::models::DRAMA_TTS { t!("drama-needs-voice") } else { t!("render-qwen-stress-needs-voice") });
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
    let limit = synth_ref_limit(p, own);
    let clones = preset.is_none();
    let continues = manifest.as_ref().is_some_and(|m| m.continuation);
    let own_ref = own_ref_file.filter(|_| clones && matching.is_none());
    let continued = (own_ref.is_none() && clones && continues).then(|| usable_continuation(project, b, limit)).flatten();
    if let (None, None, Some(v)) = (own_ref, &continued, voice.as_deref().filter(|_| clones && matching.is_none())) {
        let vp = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
        ensure_clone_transcript(&vp, v, project.lang_of(b))?;
        crate::voices::ensure_words(&vp, v, limit)?;
    }
    let reference = match (matching, own_ref, continued, voice.as_deref().filter(|_| clones)) {
        (Some(m), _, _, _) => Some((m.wav.clone(), Some(m.spoken.clone()))),
        (None, Some(r), _, _) => Some(own_reference(&p.workspace.join(pid), r, limit)?),
        (None, None, Some((_, take)), _) => Some(continuation_ref(&takes_dir(p, pid), take, take.spoken.trim())?),
        (None, None, None, Some(v)) => Some(crate::voices::prepare_reference(&p.voices_dir, v, limit, n)?),
        (None, None, None, None) => None,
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
        tts_host::qwen_at(&p.models_root, preset.is_none(), own == crate::engines::qwen_tts::ENGINE_STRESS, models.qwen.as_deref())?
    } else if own == crate::engines::audio8::ENGINE {
        tts_host::audio8(&p.repo_root, &p.models_root)?
    } else if own == crate::engines::voxcpm::ENGINE {
        tts_host::voxcpm_at(&p.repo_root, &p.models_root, models.vox.as_deref())?
    } else if own == "higgs" {
        tts_host::higgs_at(&p.repo_root, &p.models_root, models.higgs.as_deref())?
    } else {
        return Err(t!("speech-engine-unknown", engine = own.to_string()));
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
    let stress = project.settings.auto_stress && crate::engines::stress::is_russian(&b.text, project.lang_of(b));
    let prepared = if spoken.is_none() {
        Some(preparation::prepare_compiled(&b.text, &prep_opts(p, project, project.lang_of(b), own, voice.as_deref(), &[], stress), compiled).map_err(|e| t!("stress-failed", detail = e))?)
    } else {
        None
    };
    let (text, spoken) = match prepared.as_ref() {
        Some(prepared) => (prepared.text.as_str(), stx::visible(&prepared.engine_text)),
        None => {
            let text = spoken.ok_or_else(|| t!("speech-block-silent"))?;
            (text, stx::visible(&stx::for_engine(text, lang, own).0))
        }
    };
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
                        let recommended = crate::engines::recommended_sampling(own, params);
                        let req = tts_host::Request {
                            pace: if speeds { tts_host::pace_of(params.speed) } else { 1.0 },
                            text: phrase,
                            lang,
                            ref_wav: reference.as_ref().map(|(w, _)| w.as_path()),
                            ref_text: reference.as_ref().and_then(|(_, t)| t.as_deref()),
                            preset: preset.as_deref(),
                            instruct: Some(b.direction.trim()).filter(|d| !d.is_empty() && (drama || crate::engines::qwen_tts::is_engine(own))),
                            params,
                            recommended: &recommended,
                            fresh_seed: fresh.wrapping_add(salt).wrapping_add(k as u64).wrapping_add((j as u64) << 32),
                            live: live.filter(|_| !retimed).cloned(),
                            operation: "project-block-render",
                            phrase_index: j + 1,
                            phrase_count: cut.len(),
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
    let (mut out, mut seed, mut temperature) = render(&params, 0, matching.is_none().then_some(&live))?;
    let alignment = matching.map(|m| m.measure(&out, &spoken, &text));
    let correction = alignment.as_ref().map_or(1.0, |info| info.rate);
    if correction != 1.0 {
        out = at_rate(&out, correction)?;
    }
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
        if crate::text::markup::has_explicit_pause(&text) {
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
        spoken,
        direction: b.direction.clone(),
        // the pauses are carried in fitted-audio seconds: cue fitting may have retimed the whole waveform
        inserted_silence: Some(inserted_pauses_after_fit(&text, fitted.stretch).0),
        inserted_silence_inner: Some(inserted_pauses_after_fit(&text, fitted.stretch).1),
        top_k: params.top_k,
        top_p: params.top_p,
        max_tokens: params.max_tokens,
        alignment,
        voice: own_ref.map(|r| format!("ref:{}", r.file)).or_else(|| preset.clone()).or_else(|| voice.clone()).unwrap_or_default(),
        engine: match &engine {
            tts_host::Tts::Higgs(engine) => format!("higgs:{}", engine.model_key()),
            _ => models.tag(own).unwrap_or_else(|| engine_tag(p, project, own)),
        },
        fit_stretch: fitted.stretch * correction,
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

fn cue_boundary_snapshot(project: &SpeechProject, b: &Block) -> (bool, Option<f64>, Option<f64>, Option<f64>, Option<f64>, f64, bool) {
    let timed: Vec<&Block> = project.blocks().filter(|x| !x.hidden && x.start.is_some()).collect();
    let at = timed.iter().position(|x| x.id == b.id);
    let prev_end = at.and_then(|i| i.checked_sub(1)).and_then(|i| timed.get(i)).and_then(|x| x.end);
    let next_start = at.and_then(|i| timed.get(i + 1)).and_then(|x| x.start);
    (project.settings.timeline, b.start, b.end, prev_end, next_start, project.settings.max_stretch, project.settings.lead_into_silence)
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

/// `clip` — the length of the part of `samples` the project keeps: a take trimmed at its edges drops them, and the cue is
/// fitted to what is heard, not to the audio the trim hides. `already` is how much the audio kept was accelerated before
/// (a source take's `fit_stretch`): the configured cap is the limit of the sum, so only the rest of it is left to this fit.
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

/// The pauses the synthesis text asks for at its edges, seconds: the leading and trailing `[pause …]` pieces.
fn edge_pauses(text: &str) -> (f64, f64) {
    use crate::text::markup::Piece;
    let pieces = crate::text::markup::pieces(text);
    let sum = |pieces: &[Piece]| pieces.iter().filter_map(|p| if let Piece::Pause(ms) = p { Some(*ms) } else { None }).sum::<u32>() as f64 / 1000.0;
    match (pieces.iter().position(|p| matches!(p, Piece::Say(_))), pieces.iter().rposition(|p| matches!(p, Piece::Say(_)))) {
        (Some(first), Some(last)) => (sum(&pieces[..first]), sum(&pieces[last + 1..])),
        _ => (0.0, 0.0),
    }
}

fn inserted_pauses_after_fit(text: &str, stretch: f64) -> (f64, f64) {
    let pauses = stx::written_pause(text);
    let stretch = stretch.max(0.01);
    (pauses.inserted_s / stretch, pauses.inserted_inner_s / stretch)
}

fn revived_pause_record(take: &Take, restored_trailing: f64) -> (f64, f64) {
    let inner = take.inserted_silence_inner.unwrap_or(0.0).max(0.0);
    (inner + restored_trailing.max(0.0), inner)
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
    let engine = project.engine_of(&b);
    let models = RenderModels::capture(p, &[engine]);
    let model = models.tag(engine).unwrap_or_else(|| engine_tag(p, &project, engine));
    let mut out = json!({});
    for (name, entries) in [("before", Vec::new()), ("after", vec![rule])] {
        let stress = sp::stress_applies(&project, &b, &b.text);
        let read = preparation::prepare(&b.text, &prep_opts(p, &project, project.lang_of(&b), project.engine_of(&b), Some(voice_of.as_str()).filter(|v| !v.is_empty()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?.text;
        let made_of = format!("{read}|{voice_of}|{model}|{}", serde_json::to_string(project.params_of(&b)).unwrap_or_default());
        let file = format!("{}.flac", &blake3::hash(made_of.as_bytes()).to_hex()[..20]);
        let path = dir.join(&file);
        if !path.is_file() {
            progress(json!({ "type": "progress", "stage": "speech_synth", "msg": if name == "before" { t!("dict-try-before") } else { t!("dict-try-after") } }));
            let (samples, _, _) = synth_block_input(p, pid, &project, &b, 1, &pron_dict::compiled(&entries), None, None, Some(&models))?;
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

fn render_current(p: &SpeechPaths, fresh: &SpeechProject, source: &Block, key: &str) -> Result<bool, String> {
    let Some(b) = fresh.blocks().find(|b| b.id == source.id) else { return Ok(false) };
    Ok(b == source && block_key(p, fresh, b)? == key)
}

struct RenderPlan<'a> {
    project: &'a SpeechProject,
    block: &'a Block,
    compiled: &'a Compiled,
    key: String,
}

/// Озвучить один блок `count` дублями и записать их в проект; номера новых дублей. Ошибка — в блок.
fn voice_block(p: &SpeechPaths, pid: &str, id: &str, count: u32, source: &str, mut first: Option<RenderPlan<'_>>, models: Option<&RenderModels>, expected: &mut BTreeMap<String, Block>, progress: &dyn Fn(Value)) -> Result<Vec<u32>, String> {
    let mut made = Vec::new();
    for _ in 0..count {
        crate::jobs::check_cancelled()?;
        let loaded;
        let rules;
        let RenderPlan { project, block: b, compiled, key } = match first.take() {
            Some(plan) => plan,
            None => {
                loaded = crate::speech::load(&p.workspace, pid)?;
                let Some(block) = loaded.blocks().find(|b| b.id == id) else { return Ok(made) };
                rules = pron_dict::compiled_with_global(&p.repo_root, &loaded.dictionary)?;
                let key = block_key_at(p, &loaded, block, &rules, models);
                RenderPlan { project: &loaded, block, compiled: &rules, key }
            }
        };
        if expected.get(id).is_some_and(|previous| previous != b) {
            return Err(t!("speech-fragment-edited"));
        }
        // the number seeds and caches the synthesis; the take it makes is numbered under the commit lock, where a
        // recording imported meanwhile is numbered too
        let attempt = next_take_number(b)?;
        let result = synth_block_input(p, pid, project, b, attempt, compiled, None, None, models);
        if let Err(e) = &result {
            if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED {
                return Err(e.clone());
            }
        }
        let kept = super::storage::edit_checked(&p.workspace, pid, |fresh| {
            crate::jobs::check_cancelled()?;
            if let Ok((_, _, take)) = &result {
                if let Some(info) = &take.alignment {
                    if !alignment::current(p, pid, fresh, b, info)? {
                        return Err(t!("director-review-changed"));
                    }
                }
            }
            if !render_current(p, fresh, b, &key)? {
                return Err(t!("speech-fragment-edited"));
            }
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            Ok(match result {
                Ok((samples, ignored, mut take)) => {
                    let n = next_take_number(block)?;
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
                                if block.review == "approved" {
                                    block.review.clear();
                                    block.approved_take = None;
                                    block.approved_take_inferred = false;
                                }
                            }
                            block.error = None;
                            expected.insert(id.to_string(), block.clone());
                            Ok((n, ignored))
                        }
                        Err(e) => {
                            block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                            Err(e)
                        }
                    }
                }
                Err(e) => {
                    block.error = Some(sp::BlockError { key: key.clone(), text: e.clone() });
                    Err(e)
                }
            })
        })?;
        match kept {
            Ok((n, ignored)) => {
                made.push(n);
                progress(json!({ "type": "progress", "stage": "speech_block_done", "block": id, "ignored": ignored }));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(made)
}

pub(super) fn director_candidate(p: &SpeechPaths, pid: &str, id: &str, check: bool, voice: Option<&str>, rate: Option<f64>, previous: Option<&alignment::Previous>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let source = crate::speech::load(&p.workspace, pid)?;
    let original = source.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let approved = original.approved_take;
    let reference = approved.or(original.active).ok_or_else(|| t!("director-review-no-reference"))?;
    let number = next_take_number(original)?;
    let matching = match previous {
        Some(previous) => Some(alignment::prepare(p, pid, &source, original, previous)?),
        None if original.match_previous && voice.is_none() => Some(alignment::linked(p, pid, &source, original)?),
        None => None,
    };
    if let Some(voice) = voice {
        let voice = crate::voices::check_name(voice)?;
        if crate::engines::is_cloud(source.engine_of(original)) {
            return Err(t!("director-review-request"));
        }
        if crate::voices::audio_path(&p.voices_dir, &voice).is_none() {
            return Err(t!("voices-not-found", name = voice));
        }
    }
    let mut project = source.clone();
    let render = director_render(&mut project, original, voice, rate)?;
    prepare_comparison_voice(p, &project, &render, matching.is_some(), ensure_clone_transcript)?;
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    let models = RenderModels::capture(p, &[project.engine_of(&render)]);
    let key = block_key_at(p, &source, original, &compiled, Some(&models));
    let render_key = block_key_at(p, &project, &render, &compiled, Some(&models));
    let (samples, _, mut take) = synth_block_input(p, pid, &project, &render, number, &compiled, None, matching.as_ref(), Some(&models))?;
    let matched_rate = take.alignment.as_ref().map(|info| info.rate);
    crate::jobs::check_cancelled()?;
    take.text = original.text.clone();
    take.file = format!("director-{}.flac", uuid::Uuid::new_v4().simple());
    take.source = "director_candidate".into();
    take.key = key.clone();
    let path = takes_dir(p, pid).join(&take.file);
    let file = tempfile::Builder::new().prefix("director-candidate-").tempdir_in(p.workspace.join(pid)).map_err(|e| e.to_string())?;
    let tmp = file.path().join("take.flac");
    write_flac(&samples, &tmp)?;
    take.bytes = std::fs::metadata(&tmp).map_err(|e| e.to_string())?.len();
    let mut moved = false;
    let number = super::storage::edit_checked(&p.workspace, pid, |fresh| {
        crate::jobs::check_cancelled()?;
        if let Some(m) = &matching {
            if !render_current(p, fresh, original, &key)? || !alignment::current(p, pid, fresh, original, &m.info)? {
                return Err(t!("director-review-changed"));
            }
        } else if current_key(p, fresh, id)? != key {
            return Err(t!("director-review-changed"));
        }
        if voice.is_some() || rate.is_some() {
            let fresh_block = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("director-review-changed"))?;
            let mut check = fresh.clone();
            let probe = director_render(&mut check, fresh_block, voice, rate)?;
            if block_key(p, &check, &probe)? != render_key {
                return Err(t!("director-review-changed"));
            }
        }
        let b = fresh.block_mut(id).filter(|b| b.approved_take == approved && b.approved_take.or(b.active) == Some(reference)).ok_or_else(|| t!("director-review-changed"))?;
        take.n = next_take_number(b)?;
        let number = take.n;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        moved = true;
        b.takes.push(take);
        Ok(number)
    });
    let number = match number {
        Err(err) if moved => {
            if let Err(cleanup) = std::fs::remove_file(&path) {
                return Err(format!("{err}; {}: {cleanup}", path.display()));
            }
            return Err(err);
        }
        result => result?,
    };
    drop(file);
    let qc_error = if check || matching.is_some() {
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![number])]), true, false, progress).err()
    } else {
        None
    };
    crate::jobs::check_cancelled()?;
    Ok(json!({"candidate_take": number, "approved_take": approved, "reference_take":reference, "matched_rate":matched_rate, "rate":rate, "voice":voice, "qc_error": qc_error}))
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

/// Whether a take's sound is measured: the flags of `want` are read from it, and recognition judges the tail by where
/// the sound ends, so the words need it even when no flag is asked for.
fn measures_sound(want: &[String], asr_on: bool) -> bool {
    asr_on || !want.is_empty()
}

/// The pause each recognised word may sound longer by in the timing checks, seconds: the written pause after the word it
/// stands for, bounded by the take's inserted-silence record - a repaired take's audio no longer carries a pause its text
/// still asks for. An ellipsis allowance is not inserted silence and is not bounded by the record.
fn timing_pauses(take: &Take, text: &str, spoken: &str, lang: &str, heard: &[crate::voices::ref_pick::Word]) -> Vec<f64> {
    let timed: Vec<(String, f64, f64)> = heard.iter().map(|w| (w.word.clone(), w.start, w.end)).collect();
    let asked = crate::speech::take_fix::pause_after(text, spoken, lang, &timed);
    let bound = |j: usize| -> f64 {
        let last = j + 1 == asked.len();
        match (take.inserted_silence, take.inserted_silence_inner) {
            (Some(total), _) if last => total.max(0.0),
            (Some(total), None) => total.max(0.0),
            (Some(_), Some(inner)) => inner.max(0.0),
            (None, Some(inner)) => inner.max(0.0),
            (None, None) => f64::INFINITY,
        }
    };
    asked.iter().enumerate().map(|(j, (inserted, timing))| inserted.min(bound(j)) + (timing - inserted).max(0.0)).collect()
}

/// The inserted silence a take's file carries, seconds: a take that recorded it tells that, a take that never recorded one
/// (an old project) is counted from its text. The file stays whole when its edges are moved, so a cut changes what the
/// project uses, not what the file holds: [`kept_silence`] reads the part the project keeps.
fn retained_pause(take: &Take, pauses: crate::text::markup::WrittenPause) -> f64 {
    take.inserted_silence.unwrap_or(pauses.inserted_s).max(0.0)
}

/// The inserted silence the kept part of a take carries, seconds: the pauses between its phrases plus the silence left
/// before or after its speech. A cut that leaves a written pause inside the kept sound keeps charging the take for it; a
/// cut that took the pause away must not. A take's record bounds all of it.
fn kept_silence(take: &Take, pauses: crate::text::markup::WrittenPause, f: &crate::audio::flags::Features) -> f64 {
    let total = retained_pause(take, pauses);
    if take.cut.is_none() {
        return total;
    }
    let inner = take.inserted_silence_inner.unwrap_or(pauses.inserted_inner_s).max(0.0).min(total);
    let lead = (f.speech_end_s - f.trimmed_s).max(0.0);
    let tail = (f.raw_s - f.speech_end_s).max(0.0);
    total.min(inner + lead + tail).max(0.0)
}


/// How much of `from..to` is silence, seconds: the actual inserted silence a voiced-again span replaces, read from the
/// predecessor's sound rather than guessed from the record.
fn silence_seconds(x: &[f32], sr: u32, from: f64, to: f64) -> f64 {
    const FRAME: f64 = 0.01;
    let step = ((sr as f64 * FRAME) as usize).max(1);
    let a = ((from.max(0.0) * sr as f64) as usize).min(x.len());
    let b = ((to.max(from) * sr as f64) as usize).min(x.len());
    if b <= a {
        return 0.0;
    }
    let mut silent = 0usize;
    for frame in x[a..b].chunks(step) {
        let rms = (frame.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / frame.len().max(1) as f64).sqrt();
        if rms < 0.01 {
            silent += 1;
        }
    }
    silent as f64 * FRAME
}
/// The pauses a check may charge a take for: its text's, bounded by the inserted silence its sound really carries (a
/// repaired patch keeps its source text but not the pauses its cuts removed).
fn checked_pauses(take: &Take, text: &str) -> crate::text::markup::WrittenPause {
    let mut pauses = stx::written_pause(text);
    if let Some(recorded) = take.inserted_silence {
        pauses.inserted_s = pauses.inserted_s.min(recorded.max(0.0));
        // the density of speech is judged against the sound: a source pause that is not in the audio is no allowance
        pauses.total_s = pauses.total_s.min(recorded.max(0.0));
        // the inner count is its own record: a surviving edge pause is not silence between the phrases
        pauses.inserted_inner_s = pauses.inserted_inner_s.min(take.inserted_silence_inner.unwrap_or(recorded).max(0.0));
    } else if let Some(inner) = take.inserted_silence_inner {
        pauses.inserted_inner_s = pauses.inserted_inner_s.min(inner.max(0.0));
    }
    // a gap is compared with the longest pause the audio still carries between the phrases, not with the longest one the
    // text asks for: a pause a repair removed cannot excuse an unrequested gap
    pauses.max_inner_s = pauses.max_inner_s.min(pauses.inserted_inner_s);
    pauses
}

/// What a repair leaves of the inserted silence, seconds: the whole carried and the part between the phrases. A cut takes
/// silence where it cuts, but only the written pauses it reaches are lost - a tail cut takes the end pause (a small kept
/// margin stays), a gap cut takes a pause between phrases, at most the longest written one, and never one elsewhere. A
/// sentence voiced again restores the pauses of its own text (their inner seconds in `revived`), and a predecessor's
/// record stands: a pause an earlier repair removed is not brought back by a later one.
fn surviving_inserted(before: &Take, pauses: crate::text::markup::WrittenPause, edits: &[crate::speech::take_fix::Edit], revived: &[(f64, f64)]) -> (f64, f64) {
    let mut gap = 0.0;
    let mut tail = false;
    for edit in edits {
        if let crate::speech::take_fix::Edit::Cut { from, to, asked } = edit {
            if *to >= before.duration - 1e-6 {
                tail = true;
            } else {
                // a gap cut joins the phrases of one written pause: it can take no more than the longest pause the text asks
                gap += (to - from).max(0.0).min(asked.max(0.0));
            }
        }
    }
    let restored_total: f64 = revived.iter().map(|(total, _)| *total).sum();
    let restored_inner: f64 = revived.iter().map(|(_, inner)| *inner).sum();
    let base = retained_pause(before, pauses);
    if before.cut.is_none() {
        if let Some(recorded) = before.inserted_silence {
            // the predecessor already recorded what its sound carries: this repair can only take from it or restore what a
            // sentence voiced again puts back, never a pause an earlier repair removed
            let recorded = recorded.max(0.0);
            // the trailing part of the record is what is left after the inner count: successive repairs only leave that much
            let inner_before = before.inserted_silence_inner.unwrap_or(recorded.min(pauses.inserted_inner_s.max(0.0))).max(0.0);
            let trailing_before = (recorded - inner_before).max(0.0).min(pauses.trailing_s.max(0.0));
            let kept_trailing = if tail { trailing_before.min(crate::speech::take_fix::KEEP) } else { trailing_before };
            let taken_gap = gap.min((recorded - trailing_before).max(0.0));
            let total = (recorded - trailing_before - taken_gap + kept_trailing + restored_total).max(0.0);
            let inner = (inner_before - gap.min(inner_before) + restored_inner).max(0.0);
            return (total, inner);
        }
    }
    if before.cut.is_some() {
        // the file stays whole under a cut, and a patch is spliced from it: the repair only takes the silence its cuts reach
        let inner_before = before.inserted_silence_inner.unwrap_or(pauses.inserted_inner_s).max(0.0);
        let total = (base - gap.min(base)).max(0.0);
        let inner = (inner_before - gap.min(inner_before)).max(0.0);
        return (total, inner);
    }
    let trailing = if tail { pauses.trailing_s.max(0.0).min(crate::speech::take_fix::KEEP) } else { pauses.trailing_s.max(0.0) };
    let inner = (pauses.inserted_inner_s.max(0.0) - gap).max(0.0);
    // pauses at the edges of the take are part of the count but neither inner nor trailing
    let edges = (base - pauses.inserted_inner_s.max(0.0) - pauses.trailing_s.max(0.0)).max(0.0);
    (inner + trailing + edges, inner)
}

/// The inserted silence, whole and between the phrases, a patched take spliced from `x` carries. A sentence voiced again
/// replaces the silence inside its span, so only the part the predecessor no longer carried there is added back; a trimmed
/// piece keeps no leading pause, and the trailing pause written after the block's last words is put back with the piece.
fn patch_record(x: &[f32], sr: u32, old: &Take, text: &str, plan: &crate::speech::take_fix::Plan, revived_pauses: &BTreeMap<usize, (f64, f64)>) -> Result<(f64, f64), String> {
    let pauses = stx::written_pause(text);
    let mut revived = Vec::new();
    for edit in &plan.edits {
        if let crate::speech::take_fix::Edit::Revoice { sentence, from, to } = edit {
            let (piece_total, inner) = revived_pauses.get(sentence).copied().ok_or_else(|| t!("speech-fix-changed"))?;
            let old_silence = silence_seconds(x, sr, *from, *to).min(piece_total);
            revived.push(((piece_total - old_silence).max(0.0), (inner - old_silence.min(inner)).max(0.0)));
        }
    }
    Ok(surviving_inserted(old, pauses, &plan.edits, &revived))
}

/// What a patch was planned from: the block's words and synthesis key, the take it repairs, and that take's kept edges and
/// silence record. The plan and the spliced sound are made from these, so they must still be the project's at the commit.
#[derive(Clone)]
struct PatchSource {
    choice: (Option<u32>, String, Option<u32>),
    text: String,
    key: String,
    take: u32,
    file: String,
    cut: Option<[f64; 2]>,
    inserted_silence: Option<f64>,
    inserted_silence_inner: Option<f64>,
}

fn patch_source(block: &Block, key: &str, take: &Take) -> PatchSource {
    PatchSource {
        choice: (block.pinned, block.review.clone(), block.approved_take),
        text: block.text.clone(),
        key: key.to_string(),
        take: take.n,
        file: take.file.clone(),
        cut: take.cut,
        inserted_silence: take.inserted_silence,
        inserted_silence_inner: take.inserted_silence_inner,
    }
}

fn take_is_current_for_fix(take: &Take, key: &str) -> bool {
    take.key == key
}

/// Why a patch can no longer be put over the project: the words or the voice changed since the plan was made, or the
/// repaired take is gone, is no longer the active one, or its kept edges moved. A patch over the new take would carry
/// words the check never compared and a silence record that says nothing of the sound it is spliced from.
fn patch_drift(source: &PatchSource, block: &Block, key: &str) -> Option<&'static str> {
    if block.text != source.text {
        return Some("text");
    }
    if key != source.key {
        return Some("key");
    }
    if block.active != Some(source.take) || source.choice != (block.pinned, block.review.clone(), block.approved_take) {
        return Some("take");
    }
    let Some(take) = block.takes.iter().find(|t| t.n == source.take) else { return Some("take") };
    (take.file != source.file || take.cut != source.cut || take.inserted_silence != source.inserted_silence || take.inserted_silence_inner != source.inserted_silence_inner)
        .then_some("take")
}

/// The patch spliced from the take whose sound it was planned over: written beside the block's takes and made the active
/// take. Refused when the project no longer is the one the plan was made from - the person voices the block again then,
/// rather than keeping a patch keyed to words and a take the check never judged.
fn commit_patch(p: &SpeechPaths, pid: &str, id: &str, source: &PatchSource, out: &[f32], surviving: f64, surviving_inner: f64) -> Result<u32, String> {
    super::storage::edit_checked(&p.workspace, pid, |fresh| -> Result<u32, String> {
        let key = current_key(p, fresh, id)?;
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        if patch_drift(source, block, &key).is_some() {
            return Err(t!("speech-fix-changed"));
        }
        let n = next_take_number(block)?;
        let file = format!("{id}-{n}.flac");
        let path = takes_dir(p, pid).join(&file);
        write_flac(out, &path)?;
        let base = block.takes.iter().find(|t| t.n == source.take).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
        let mut take = base;
        take.n = n;
        take.file = file;
        take.duration = out.len() as f64 / SR as f64;
        take.bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        take.key = key;
        take.source = "patch".into();
        take.created = sp::now();
        take.qc = None;
        take.cut = None;
        take.inserted_silence = Some(surviving);
        take.inserted_silence_inner = Some(surviving_inner);
        take.tidy = None;
        take.tidy_pauses = None;
        take.text = source.text.clone();
        block.takes.push(take);
        if block.pinned.is_none() {
            block.active = Some(n);
            if block.review == "approved" {
                block.review.clear();
                block.approved_take = None;
                block.approved_take_inferred = false;
            }
        }
        Ok(n)
    })
}

struct CheckAudio {
    path: PathBuf,
    _work: Option<tempfile::TempDir>,
}

impl CheckAudio {
    fn prepare(file: PathBuf, take: &Take) -> Result<Self, String> {
        let Some([start, end]) = take.cut else { return Ok(Self { path: file, _work: None }) };
        let work = tempfile::Builder::new().prefix("qc-cut-").tempdir().map_err(|e| e.to_string())?;
        let decoded = work.path().join("decoded.wav");
        crate::audio::media::extract_audio(&file, &decoded, SR, 1)?;
        let (samples, _) = crate::audio::wavio::read_mono_f32(&decoded)?;
        let first = ((start * SR as f64) as usize).min(samples.len());
        let last = ((end * SR as f64) as usize).clamp(first, samples.len());
        if first == last {
            return Err(format!("{}: empty QC range {start}..{end}", file.display()));
        }
        let path = work.path().join("kept.wav");
        crate::audio::wavio::write_mono_f32(&path, &samples[first..last], SR)?;
        std::fs::remove_file(decoded).map_err(|e| e.to_string())?;
        Ok(Self { path, _work: Some(work) })
    }
}

// ASR hears only the kept interval. Subtitle export and fragment edits use positions in the original file.
fn place_checked_words(take: &Take, words: &mut [crate::voices::ref_pick::Word]) {
    if let Some([start, end]) = take.cut {
        for word in words {
            word.start = (word.start + start).clamp(start, end);
            word.end = (word.end + start).clamp(word.start, end);
        }
    }
}

fn checked_timings(take: &Take, words: &[crate::voices::ref_pick::Word]) -> Vec<(String, f64, f64)> {
    let at = |s: f64| {
        let rounded = (s * 1000.0).round() / 1000.0;
        take.cut.map_or(rounded, |[a, z]| rounded.clamp(a, z))
    };
    words.iter().map(|w| (w.word.clone(), at(w.start), at(w.end))).collect()
}

/// Где кончается звук той части дубля, которую использует проект: последний громкий кадр, но не дальше края `cut`.
/// Без замеров звука — край `cut`: обрезанный хвост дефектом не считается.
fn used_sound_end(take: &Take, features: Option<&crate::audio::flags::Features>) -> f64 {
    let (start, end) = take.cut.map_or((0.0, take.duration), |c| (c[0], c[1]));
    features.map_or(end, |f| (start + f.speech_end_s).min(end))
}

fn sound_flags(take: &Take, spoken: &str, lang: &str, pace: f64, file: &Path, want: &[String], norm: crate::audio::flags::Norm) -> Result<(crate::audio::flags::Features, Vec<String>), String> {
    const SR: u32 = 24_000;
    let tmp = tempfile::Builder::new().prefix("flags-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    crate::audio::media::extract_audio(file, &wav, SR, 1)?;
    let (samples, _) = crate::audio::wavio::read_mono_f32(&wav)?;
    Ok(sound_verdict(take, spoken, lang, pace, &samples, want, norm))
}

/// The measured sound of a take's kept samples and the flags of `want` it raises. The take's record and text say which
/// written silence those samples carry, so a pause the synthesis inserted is not judged as a defect of the model.
fn sound_verdict(take: &Take, spoken: &str, lang: &str, pace: f64, samples: &[f32], want: &[String], norm: crate::audio::flags::Norm) -> (crate::audio::flags::Features, Vec<String>) {
    const SR: u32 = 24_000;
    let on = |k: &str| want.iter().any(|w| w == k);
    let features = crate::audio::flags::measure(samples, SR, on("whistle"), on("audio_repeat"));
    // a written pause ([pause 5s] or an ellipsis) is silence the take is meant to carry: it is neither little speech,
    // nor a pause to mend, nor length to measure the words by, nor a runaway or cutoff of the model
    let mut pause = checked_pauses(take, &take.text);
    let written_silence = kept_silence(take, pause, &features);
    if take.cut.is_some() {
        // the density of speech is judged on the kept samples: a pause the cut took away is not silence they carry
        pause.total_s = pause.total_s.min(written_silence);
    }
    let mut raised = crate::audio::flags::flags(&features, want, spoken, norm, pause);
    if on("defect") {
        let chars = stx::visible(spoken).chars().filter(|c| c.is_alphanumeric()).count();
        // the samples are the take's kept part: only the written pause they still carry is not a defect of the model
        if let Some(d) = tts_host::defect(samples, SR as i32, chars, lang, pace, written_silence) {
            raised.insert(0, d.to_string());
        }
    }
    (features, raised)
}

/// The language a block's take is checked in: the block's own, or under «auto» the one its text is read in
/// (`block_lang`: Russian for a Cyrillic text, as its stresses and numbers are). The check knows the words it expects,
/// so it does not leave their language to be guessed from the sound: a Russian phrase in a voice with an accent was
/// heard as Ukrainian and failed the check. «auto» stays for a text the rules name no language for.
fn take_language(project: &SpeechProject, b: &Block) -> String {
    Some(crate::text::prep::block_lang(&b.text, project.lang_of(b))).filter(|l| !l.is_empty()).unwrap_or_else(|| "auto".into())
}

/// The block's text prepared for its engine: `engine_text` is the words it is given, with the pauses and tempo the text
/// asks for still in `text` (a sentence voiced again alone is prepared from its own written text). `stress` says whether
/// the Russian stress model is applied: the voicing does it, a check must not need the model to judge audio it has.
#[cfg(test)]
fn prepared_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str, stress: bool) -> Result<crate::text::prep::Prepared, String> {
    let entries = dictionary(p, project);
    preparation::prepare(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), project.voice_of(b).as_deref(), &entries, stress))
        .map_err(|e| t!("stress-failed", detail = e))
}

/// Whether the projections of a block's sentences add up to the block's own projection: a sentence prepared alone can be
/// given words the whole block was not (a rule anchored to the block's start, a speaker label only a line's start has),
/// and a repair by sentence would then voice words the checked take never said. Whitespace is not a difference: a pause
/// after the last sentence projects to an empty sentence that only adds a space.
pub(super) fn sentence_projections_add_up(projected: &[String], whole: &str) -> bool {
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
    checked_text_of(p, project, b, text, false)
}

fn take_check_text(p: &SpeechPaths, project: &SpeechProject, block: &Block, take: &Take) -> Result<String, String> {
    match take.source.as_str() {
        "own" => Ok(stx::visible(&take.text)),
        "director_candidate" | "ab" if !take.spoken.trim().is_empty() => Ok(take.spoken.clone()),
        _ => engine_text_of(p, project, block, &take.text),
    }
}

/// The engine projection, including the adapter that filters provider-specific text.
pub(super) fn expected_spoken(prepared: &crate::text::prep::Prepared) -> String {
    prepared.engine_text.clone()
}

/// The words the check compares the sound against: the engine's projection, but a stress mark the engine would read as an
/// acute is dropped instead of written as one — recognition never hears it, whatever language the block names.
fn checked_text_of(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str, stress: bool) -> Result<String, String> {
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    let voice = effective_voice(p, project, b)?;
    preparation::prepare_for_check(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), voice.as_deref(), &[], stress), &compiled)
        .map(|prepared| expected_spoken(&prepared))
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

fn same_take_check_source(snapshot: &Take, current: &Take) -> bool {
    snapshot.n == current.n
        && snapshot.file == current.file
        && snapshot.cut == current.cut
        && snapshot.key == current.key
        && snapshot.text == current.text
        && snapshot.source == current.source
        && snapshot.direction == current.direction
        && snapshot.voice == current.voice
        && snapshot.engine == current.engine
        && snapshot.bytes == current.bytes
}

fn may_adopt_check_result(block: &Block, active_at_check_start: Option<u32>) -> bool {
    block.pinned.is_none() && block.review != "approved" && block.active == active_at_check_start
}

/// How the check ranks a take: one that passed beats one that did not, then fewer word errors, then the voice closer to
/// the reference.
fn check_rank(c: &crate::audio::qc::Check) -> (bool, f64, f64) {
    (!c.ok(), c.wer, -c.similarity.unwrap_or(0.0))
}

/// The best of a block's checked takes, the one left active.
fn best_checked(checks: &[(u32, crate::audio::qc::Check)]) -> Option<&(u32, crate::audio::qc::Check)> {
    checks.iter().min_by(|a, b| check_rank(&a.1).partial_cmp(&check_rank(&b.1)).unwrap_or(std::cmp::Ordering::Equal))
}

/// Why a block stands failed: a recognition verdict that did not pass, a voice unlike the reference, or the defects the
/// check named.
fn check_error_text(qc: &crate::audio::qc::Check) -> String {
    if qc.text_checked && !qc.passed {
        t!("speech-qc-failed", heard = qc.heard.clone())
    } else if qc.similar == Some(false) {
        t!("speech-qc-unlike", similarity = format!("{:.2}", qc.similarity.unwrap_or(0.0)))
    } else {
        t!("speech-qc-defects", list = crate::audio::qc::issue_names(&qc.issues))
    }
}

/// What a check did: the blocks whose checked take failed, those whose script or key changed while the audio was checked,
/// and the script and key each block's verdict was computed against, so a finalizer can compare with the snapshot that was
/// actually checked, not the one its own caller started from.
pub(crate) struct CheckOutcome {
    pub failed: Vec<String>,
    /// Blocks whose script changed while the audio was checked: the kept-recording job on top of this branch reads it.
    pub skipped: Vec<String>,
    /// The script and key the verdict of each checked block was computed against, keyed by block id. A script changed
    /// then restored while the audio was checked makes these differ from the caller's own snapshot, and its verdict must
    /// be discarded rather than attached to the restored script.
    pub checked: BTreeMap<String, (String, String)>,
}

fn has_similarity_reference(take: &Take) -> bool {
    if take.source == "own" { return false; }
    // An alternate preset or cloud voice has no local reference, even if the original block did.
    if matches!(take.source.as_str(), "director_candidate" | "ab") && take.alignment.is_none() {
        let engine = take.engine.split(':').next().unwrap_or_default();
        return !crate::engines::is_cloud(engine) && preset_of(engine, Some(&take.voice)).is_none();
    }
    true
}

fn comparison_voice(take: &Take) -> Result<Option<String>, String> {
    if matches!(take.source.as_str(), "director_candidate" | "ab") && take.alignment.is_none()
        && !take.voice.is_empty() && !take.voice.starts_with("ref:") && has_similarity_reference(take)
    {
        return crate::voices::check_name(&take.voice).map(Some);
    }
    Ok(None)
}

fn needs_similarity(project: &SpeechProject, made: &BTreeMap<String, Vec<u32>>, sim_on: bool) -> bool {
    sim_on
        && made.iter().any(|(id, takes)| {
            project
                .blocks()
                .find(|b| &b.id == id)
                .is_some_and(|b| b.takes.iter().filter(|t| takes.contains(&t.n)).any(has_similarity_reference))
        })
}

/// `recognise` checks the text by recognition whatever the project's settings say.
pub(crate) fn check_takes(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, recognise: bool, adopt: bool, progress: &dyn Fn(Value)) -> Result<CheckOutcome, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let mut expected = project.blocks().filter(|b| made.contains_key(&b.id)).map(|b| (b.id.clone(), b.clone())).collect();
    check_run(p, pid, made, recognise, adopt, &mut expected, progress)
}

fn check_batches<T>(group: &[T], limit: usize, mut run: impl FnMut(&[T]) -> Result<(), String>) -> Result<(), String> {
    for batch in group.chunks(limit) {
        crate::jobs::check_cancelled()?;
        run(batch)?;
    }
    Ok(())
}

fn check_run(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, recognise: bool, adopt: bool,
    expected: &mut BTreeMap<String, Block>, progress: &dyn Fn(Value)) -> Result<CheckOutcome, String> {
    let initial = crate::speech::load(&p.workspace, pid)?;
    if !initial.blocks().any(|b| made.contains_key(&b.id) && expected.get(&b.id) == Some(b)) {
        return Ok(CheckOutcome { failed: Vec::new(), skipped: made.keys().cloned().collect(), checked: BTreeMap::new() });
    }
    tts_host::make_room(&p.models_root);
    let settings = &initial.settings;
    let asr_on = recognise || settings.qc.asr_check || settings.qc.takes > 1;
    let sim_on = settings.qc.similarity;
    let want = settings.qc.heuristics.clone();
    // a kept recording is its own reference: when every take being checked is one, no similarity model is loaded, so a
    // missing WeSpeaker cannot abort a self-checked recording
    let needs_similarity = needs_similarity(&initial, made, sim_on);
    drop(initial);
    crate::app::ensure_job_components(&p.repo_root, &p.models_root, needs_similarity, false, &|ev| progress(ev))?;
    if asr_on {
        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
        let vad = crate::engines::vad::missing(&p.models_root);
        crate::app::ensure_components(&p.repo_root, &vad.iter().map(String::as_str).collect::<Vec<_>>(), &|ev| progress(ev))?;
    }
    let mut embedder = if needs_similarity {
        Some(dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let threshold = dub_faces::voice_cos_threshold() as f64;
    let mut heard_all = BTreeMap::new();
    if asr_on {
        let project = crate::speech::load(&p.workspace, pid)?;
        let mut groups = BTreeMap::<String, Vec<(&String, &Take)>>::new();
        for b in project.blocks() {
            let Some(takes) = made.get(&b.id) else { continue };
            if expected.get(&b.id) != Some(b) { continue; }
            let group = groups.entry(take_language(&project, b)).or_default();
            group.extend(b.takes.iter().filter(|t| takes.contains(&t.n)).map(|t| (&b.id, t)));
        }
        let count: usize = groups.values().map(Vec::len).sum();
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("render-qc-start", count = count as i64) }));
        for (lang, group) in groups {
            check_batches(&group, 16, |batch| {
                let mut inputs = Vec::new();
                let mut files = Vec::new();
                for &(id, take) in batch {
                    crate::jobs::check_cancelled()?;
                    let input = CheckAudio::prepare(takes_dir(p, pid).join(&take.file), take)?;
                    files.push((input.path.clone(), lang.clone(), id.clone()));
                    inputs.push(input);
                }
                crate::jobs::check_cancelled()?;
                let mut results = crate::app::recognition::transcribe_many(&p.repo_root, &p.models_root, &files)?;
                for (&(id, take), input) in batch.iter().zip(inputs) {
                    let heard = results.remove(&input.path).ok_or_else(|| format!("{}: not recognised", input.path.display()))?;
                    heard_all.insert((id.clone(), take.n), (lang.clone(), heard));
                }
                Ok(())
            })?;
        }
    }
    let mut refs: BTreeMap<String, Vec<f32>> = BTreeMap::new();
    // A take voiced from a text that has since changed is stale, not broken: judging its sound against the new text would
    // mark the block failed after every text edit. Its verdict stays as it was, and voicing the block anew is the mending.
    let mut failed = Vec::new();
    let mut skipped = Vec::new();
    let mut checked = BTreeMap::new();
    for (i, (id, takes)) in made.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        progress(json!({ "type": "progress", "stage": "speech_qc", "msg": t!("speech-qc-block", n = (i + 1) as i64, total = made.len() as i64), "pct": (i * 100 / made.len().max(1)) as i64 }));
        let project = crate::speech::load(&p.workspace, pid)?;
        let Some(b) = project.blocks().find(|b| &b.id == id).filter(|b| expected.get(id) == Some(*b)).cloned() else {
            skipped.push(id.clone());
            continue;
        };
        // the script and key this check is computed for: a block edited while the audio is checked gets no verdict from it,
        // and its failure is not reported as a verdict on the script that replaced it
        let checked_text = b.text.clone();
        let checked_key = block_key(p, &project, &b)?;
        checked.insert(id.clone(), (checked_text.clone(), checked_key.clone()));
        let lang = take_language(&project, &b);
        let strictness = project.settings.qc.strictness.clone();
        let library_voice = project.voice_of(&b).filter(|v| preset_of(project.engine_of(&b), Some(v)).is_none());
        // a recording is its own reference; a take generated for a block with an own reference is compared to that
        // reference sound only when synthesis would clone from it (a preset voice speaks instead of the recording), and the
        // library embedding is resolved only if a take actually needs it
        let engine = crate::engines::get(project.engine_of(&b));
        let presets: Vec<&str> = engine.as_ref().map(|m| m.presets.iter().map(|p| p.id).collect()).unwrap_or_default();
        let clones_too = engine.as_ref().is_some_and(|m| m.clone != "none");
        let preset = match (presets.is_empty(), project.voice_of(&b).as_deref()) {
            (true, _) => false,
            (false, None) => true,
            (false, Some(v)) if presets.contains(&v) => true,
            (false, Some(_)) => !clones_too,
        };
        let own_ref = b.own_ref.as_ref().filter(|r| !r.file.is_empty() && !preset && !crate::engines::is_cloud(project.engine_of(&b))).cloned();
        let mut own_ref_emb: Option<Vec<f32>> = None;
        let mut checks: Vec<(u32, crate::audio::qc::Check)> = Vec::new();
        for take in judged_takes(&b, takes, &checked_key) {
            let input = CheckAudio::prepare(takes_dir(p, pid).join(&take.file), take)?;
            let file = input.path.clone();
            let alternate = comparison_voice(take)?;
            let voice = alternate.as_deref().or(library_voice.as_deref());
            let norm = voice_norm(&project, alternate.as_deref().or(project.voice_of(&b).as_deref()));
            let reference = if !has_similarity_reference(take) {
                None
            } else {
                match own_ref.as_ref().filter(|_| alternate.is_none() && take.alignment.is_none() && !b.match_previous) {
                    Some(r) => match embedder.as_mut() {
                        Some(emb) => {
                            if own_ref_emb.is_none() {
                                let audio = p.workspace.join(pid).join("refs").join(&r.file);
                                own_ref_emb = Some(voice_embedding(emb, &audio)?);
                            }
                            own_ref_emb.clone()
                        }
                        None => None,
                    },
                    None => match (&mut embedder, voice) {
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
                    },
                }
            };
            let spoken = take_check_text(p, &project, &b, take)?;
            let sound = if measures_sound(&want, asr_on) {
                let flags = sound_flags(take, &spoken, &lang, asked_pace(&project, &b), &file, &want, norm)?;
                Some((spoken.as_str(), flags))
            } else {
                None
            };
            let mut check = if asr_on {
                let Some((language, result)) = heard_all.remove(&(id.clone(), take.n)) else { continue };
                if language != lang { continue; }
                let mut heard = result?;
                place_checked_words(take, &mut heard.words);
                let expected = &spoken;
                let (expected, heard_said) = crate::audio::qc::said_alike(&expected, &heard.text, &crate::text::prep::block_lang(&b.text, &lang))?;
                let mut c = crate::audio::qc::check(&expected, &heard_said, &strictness, &lang);
                c.heard = heard.text.clone();
                // the written pause a word may carry is the one the text writes after that word, not the longest pause of
                // the block: an unrelated stretched word elsewhere is still a defect
                let pauses_after = timing_pauses(take, &b.text, &expected, &lang, &heard.words);
                c.issues = crate::audio::qc::timing_issues(&heard.words, used_sound_end(take, sound.as_ref().map(|(_, (f, _))| f)), &pauses_after);
                if crate::audio::qc::repeated(&crate::audio::qc::normalize_in(&expected, &lang), &crate::audio::qc::normalize_in(&heard_said, &lang)) {
                    c.issues.push("repeat".to_string());
                }
                if (take.source == "own" && heard.words.is_empty()) || non_speech(p, &file)? {
                    c.issues.push("noise".to_string());
                }
                c.timed = checked_timings(take, &heard.words);
                c
            } else {
                crate::audio::qc::Check { passed: true, ..Default::default() }
            };
            if let Some((spoken, (features, raised))) = sound {
                check.speech_secs = Some(features.trimmed_s);
                check.syllables = Some(crate::audio::flags::syllables(&spoken));
                check.lufs = features.lufs;
                let mut suspects: Vec<String> = Vec::new();
                for flag in raised {
                    match crate::audio::flags::role(&flag) {
                        crate::audio::flags::Role::Defect => check.issues.push(flag),
                        crate::audio::flags::Role::Note => check.notes.push(flag),
                        crate::audio::flags::Role::Suspect => suspects.push(flag),
                    }
                }
                if !suspects.is_empty() && !asr_on && !crate::app::recognition::supports_optional_check(&p.repo_root, &p.models_root, &lang) {
                    check.notes.extend(suspects);
                    check.notes.push("unsupported_language".to_string());
                    tracing::warn!(block = %b.id, %lang, "optional speech check needs manual listening: unsupported recognition language");
                } else if !suspects.is_empty() {
                    // a suspect is recognised by the pair, as in Game Dub: the studio's model and the other one when it is here
                    let first = if asr_on {
                        check.heard.clone()
                    } else {
                        crate::app::recognition::ensure(&p.repo_root, &p.models_root, "", &|ev| progress(ev))?;
                        let mut heard = crate::app::recognition::transcribe(&p.repo_root, &p.models_root, &file, &lang, &b.id)?;
                        place_checked_words(take, &mut heard.words);
                        check.timed = checked_timings(take, &heard.words);
                        check.heard = heard.text.clone();
                        heard.text
                    };
                    let second = crate::app::recognition::second_opinion(&p.repo_root, &p.models_root, &file, &lang)?.map(|h| h.text);
                    // numbers are written alike on both sides before the texts are compared: a recogniser writes
                    // «18.30» and «150» where the take's text says them in words, and that is not mush
                    let said_lang = crate::text::prep::block_lang(&b.text, &lang);
                    // the confirmation reads the same projection, with synthesis tags and stress marks off: the flags
                    // cleaner must not see a tag or a combining acute where the engine read plain words
                    let written: String = stx::visible(spoken).chars().filter(|c| !('\u{0300}'..='\u{036f}').contains(c)).collect();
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
        let outcome = super::storage::edit_checked(&p.workspace, pid, |fresh| {
            let current = fresh.blocks().find(|b| &b.id == id).map(|b| block_key(p, fresh, b)).transpose()?;
            let Some(block) = fresh.block_mut(id) else { return Ok((false, true)) };
            if *block != b || current.as_ref() != Some(&checked_key) {
                return Ok((false, true));
            }
            let mut saved = Vec::new();
            for (n, c) in &checks {
                if let Some(t) = block.takes.iter_mut().find(|t| t.n == *n) {
                    if !b.takes.iter().find(|old| old.n == *n).is_some_and(|old| same_take_check_source(old, t)) {
                        continue;
                    }
                    t.qc = marked(Some(c.clone()), &t.flawed);
                    if let Some(qc) = &t.qc {
                        saved.push((*n, qc.clone()));
                    }
                }
            }
            let Some(best) = best_checked(&saved) else { return Ok((false, true)) };
            if adopt && may_adopt_check_result(block, b.active) {
                block.active = Some(best.0);
            }
            if adopt && block.active == Some(best.0) && block.review != "approved" {
                if best.1.ok() {
                    if block.error.as_ref().is_some_and(|error| error.key == checked_key) {
                        block.error = None;
                    }
                } else {
                    block.error = Some(sp::BlockError { key: checked_key.clone(), text: check_error_text(&best.1) });
                }
            }
            expected.insert(id.clone(), block.clone());
            Ok((!best.1.ok() && (!adopt || may_adopt_check_result(block, Some(best.0))), false))
        })?;
        match outcome {
            (true, _) => failed.push(id.clone()),
            (_, true) => {
                skipped.push(id.clone());
                checked.remove(id);
            }
            _ => {}
        }
    }
    Ok(CheckOutcome { failed, skipped, checked })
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
    let start = scope.from.as_ref().and_then(|f| project.blocks().position(|b| &b.id == f)).unwrap_or(0);
    let selected = scope.ids.as_ref().map(|ids| ids.iter().collect::<HashSet<_>>());
    project.blocks().skip(start).filter(|b| selected.as_ref().is_none_or(|ids| ids.contains(&b.id))).map(|b| b.id.clone()).collect()
}

/// Whether an engine that cannot speak without a voice leaves the block unvoiceable: Drama 3 and the Russian-stress
/// Qwen clone take the block's own reference before any library voice, so that reference is a voice for them too.
fn lacks_a_voice(engine: &str, voice: Option<&str>, own_ref: bool) -> bool {
    let by_reference_only = engine == crate::engines::models::DRAMA_TTS || engine == crate::engines::qwen_tts::ENGINE_STRESS;
    by_reference_only && voice.is_none() && !own_ref
}

/// Whether the block is voiced by its own block-local reference — the sound and its text uploaded for the block, which
/// `synth_block_input` takes before any library voice. An engine that picks one of its
/// own presets when the block has no library voice would not use the reference, so only a preset-less clone counts.
fn speaks_own_ref(project: &SpeechProject, b: &Block) -> bool {
    !b.match_previous && b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty())
        && crate::engines::get(project.engine_of(b)).is_some_and(|e| e.clone != "none" && e.presets.is_empty())
}

/// Why the `wanted` blocks cannot be voiced for want of a voice: those whose engine speaks only a library voice and
/// who have none, by number and text; and what to do when the library has no voice to give them. None when every one
/// has a voice.
pub(crate) fn no_voice(p: &SpeechPaths, project: &SpeechProject, wanted: &[String]) -> Option<String> {
    let wanted: HashSet<_> = wanted.iter().collect();
    let silent: Vec<String> = project
        .blocks()
        .enumerate()
        .filter(|(_, b)| wanted.contains(&b.id) && !b.hidden && !sp::says_nothing_in(project, b) && project.voice_of(b).is_none() && !speaks_own_ref(project, b))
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
    let wanted: HashSet<_> = wanted.iter().collect();
    let mut engines: Vec<&str> = Vec::new();
    for b in project.blocks().filter(|b| wanted.contains(&b.id) && !b.hidden && !sp::says_nothing_in(project, b)) {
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
    let ordered = wanted(&project, scope);
    let wanted: HashSet<_> = ordered.iter().collect();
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
    if let Some(e) = no_voice(p, &project, &ordered) {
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
    let mut heard = HashSet::new();
    for b in project.blocks().filter(|b| wanted.contains(&b.id) && !b.hidden && !b.match_previous && b.own_ref.as_ref().is_none_or(|r| r.file.is_empty())) {
        let Some(voice) = project.voice_of(b) else { continue };
        let clones = crate::engines::get(project.engine_of(b)).is_some_and(|e| e.clone != "none" && !e.presets.iter().any(|x| x.id == voice));
        if !clones || !heard.insert(voice.clone()) {
            continue;
        }
        if crate::voices::read_transcript(&p.voices_dir, &voice).is_none_or(|t| t.trim().is_empty()) && library.iter().any(|x| x.name == voice) {
            let vp = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
            crate::voices::transcribe_in(&vp, &voice, project.lang_of(b), progress)?;
        }
    }
    // the build of the voicing device the local engines run on, once their models are here
    let mut builds: Vec<&str> = Vec::new();
    let higgs = used.contains(&"higgs") && crate::engines::acpp::higgs_gguf(&p.models_root).is_ok_and(|p| p.is_file());
    let supertonic = used.contains(&crate::engines::supertonic::ENGINE) && crate::engines::supertonic::installed(&p.models_root);
    let audio8 = used.contains(&crate::engines::audio8::ENGINE) && crate::engines::audio8::installed(&p.models_root);
    let voxcpm = used.contains(&crate::engines::voxcpm::ENGINE) && crate::engines::voxcpm::installed(&p.models_root);
    if higgs || supertonic || audio8 || voxcpm {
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
    if project.blocks().any(|b| wanted.contains(&b.id) && sp::stress_applies(&project, b, &b.text)) {
        crate::app::ensure_components(&p.repo_root, &[crate::engines::stress::COMPONENT, "onnxruntime"], &|ev| progress(ev))?;
    }
    if project.blocks().any(|b| wanted.contains(&b.id) && project.engine_of(b) == "google") {
        google_prefetch(p, pid, &wanted, scope, qc.takes, progress)?;
    }
    let checking = qc.asr_check || qc.takes > 1 || qc.similarity || !qc.heuristics.is_empty();
    let (mut done, mut failed, mut skipped) = (0usize, Vec::new(), 0usize);
    let mut made: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut expected = BTreeMap::new();
    let mut checked_early = HashSet::new();
    let mut qc_failed = Vec::new();
    let total = ordered.len();
    let models = RenderModels::capture(p, &["higgs", crate::engines::qwen_tts::ENGINE, crate::engines::voxcpm::ENGINE]);
    let models = Some(&models);
    let mut pending = ordered.iter().enumerate().peekable();
    'render: while pending.peek().is_some() {
        crate::jobs::check_cancelled()?;
        let project = crate::speech::load(&p.workspace, pid)?;
        let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
        let mut key_for = key_calculator(p, &project, &compiled, preparation::voice_tags, models);
        // Skipped blocks share a snapshot. A render may change the next continuation, even on retry.
        let mut blocks = project.blocks();
        let (i, id, b, key) = loop {
            let Some(&(i, id)) = pending.peek() else { break 'render };
            crate::jobs::check_cancelled()?;
            let Some(b) = blocks.find(|b| &b.id == id).or_else(|| {
                blocks = project.blocks();
                blocks.find(|b| &b.id == id)
            }) else {
                pending.next();
                continue;
            };
            // QC can change the active reference or make it unusable without changing the block's position.
            if checking && b.match_previous && !b.hidden && !sp::says_nothing_in(&project, b)
                && (b.review != "approved" || should_render(&project, b, "", scope)) {
                if let Some(left) = sp::previous_visible(&project, b) {
                    if let Some(takes) = made.get(&left.id).filter(|_| !checked_early.contains(&left.id)) {
                        let batch = BTreeMap::from([(left.id.clone(), takes.clone())]);
                        qc_failed.extend(check_synth_batch(p, pid, &batch, random_seed, models, &mut expected, progress)?);
                        checked_early.insert(left.id.clone());
                        continue 'render;
                    }
                }
            }
            pending.next();
            let key = key_with_current_source(b, |b| sp::continuation_source(&project, b), &mut key_for);
            if !should_render(&project, b, &key, scope) {
                skipped += 1;
                continue;
            }
            break (i, id, b, key);
        };
        progress(json!({ "type": "progress", "stage": "speech_synth", "msg": t!("speech-synth-block", n = (i + 1) as i64, total = total as i64, text = sp::visible_snippet(&b.text)), "pct": (i * 100 / total.max(1)) as i64 }));
        let first = RenderPlan { project: &project, block: b, compiled: &compiled, key };
        let result = voice_block(p, pid, id, qc.takes, if qc.takes > 1 { "multitake" } else { "synth" }, Some(first), models, &mut expected, progress);
        match result {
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
    if checking {
        made.retain(|id, _| !checked_early.contains(id));
        qc_failed.extend(check_synth_batch(p, pid, &made, random_seed, models, &mut expected, progress)?);
    }
    crate::jobs::check_cancelled()?;
    if done == 0 && !failed.is_empty() {
        return Err(t!("speech-synth-all-failed", error = failed[0]["error"].as_str().unwrap_or("").to_string()));
    }
    Ok(json!({ "done": done, "failed": failed, "skipped": skipped, "qc_failed": qc_failed }))
}

fn check_synth_batch(p: &SpeechPaths, pid: &str, made: &BTreeMap<String, Vec<u32>>, retry: bool, models: Option<&RenderModels>,
    expected: &mut BTreeMap<String, Block>, progress: &dyn Fn(Value)) -> Result<Vec<String>, String> {
    if made.is_empty() {
        return Ok(Vec::new());
    }
    let mut failed = check_run(p, pid, made, false, true, expected, progress)?.failed;
    if retry && !failed.is_empty() {
        let mut again = BTreeMap::new();
        for id in &failed {
            match voice_block(p, pid, id, 1, "retry", None, models, expected, progress) {
                Ok(ns) => { again.insert(id.clone(), ns); }
                Err(e) if e.starts_with(crate::jobs::ENGINE_STUCK) || e == crate::jobs::CANCELLED => return Err(e),
                Err(e) => tracing::warn!("voicing retry for block {id} failed: {e}"),
            }
        }
        if !again.is_empty() {
            let retried = check_run(p, pid, &again, false, true, expected, progress)?;
            failed.retain(|id| !again.contains_key(id));
            failed.extend(retried.failed);
        }
    }
    Ok(failed)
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

pub(super) struct VoiceClip {
    pub samples: Vec<f32>,
    pub words: Vec<(String, f64, f64)>,
}

pub(super) fn voice_clip(project: &SpeechProject, b: &Block, take: &Take, src: &Path, wav: &Path) -> Result<VoiceClip, String> {
    crate::audio::media::extract_audio(src, wav, SR, 1)?;
    let (samples, _) = crate::audio::wavio::read_mono_f32(wav)?;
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
    let samples = match &tidied { Some(t) => t.samples.clone(), None => samples };
    let mut samples = match project.fx_of(b) {
        Some(fx) => crate::voices::fx::apply(&samples, SR, fx)?,
        None => samples,
    };
    if project.settings.level_pieces {
        crate::audio::loudness::level_piece(&mut samples, SR);
    }
    b.mix.apply(&mut samples, SR);
    let [from, to] = take.cut.unwrap_or([0.0, f64::INFINITY]);
    let place = |secs: f64| tidied.as_ref().map_or(secs, |t| t.at(secs));
    let words = take.qc.as_ref().map(|q| q.timed.iter()
        .filter(|(_, a, z)| *a >= from && *z <= to)
        .map(|(word, a, z)| (word.clone(), place(a - from), place(z - from)))
        .collect()).unwrap_or_default();
    Ok(VoiceClip { samples, words })
}

pub(super) fn planned_breath(enabled: bool, end: Option<usize>, at: usize, index: usize, samples: &[f32]) -> Option<(usize, Vec<f32>)> {
    let end = end.filter(|_| enabled)?;
    let gap = at.saturating_sub(end) as f64 / SR as f64;
    if !(0.40..=1.80).contains(&gap) {
        return None;
    }
    let level = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt();
    let mut audio = breath(SR, index, level);
    let margin = (0.04 * SR as f64) as usize;
    let start = at.saturating_sub(audio.len() + margin).max(end + margin);
    audio.truncate(at.saturating_sub(start));
    Some((start, audio))
}

pub(super) const CUT_FADE: usize = SR as usize * 30 / 1000;

pub(super) fn cut_removed(into: usize) -> f32 {
    if into < CUT_FADE { 1.0 - (1.0 - into as f32 / CUT_FADE as f32) } else { 1.0 }
}

/// Перебивание обрывает предыдущую реплику: её звук после `cut` уходит из склейки за 30 мс; перебивание, что начато
/// раньше самой реплики, её не трогает.
pub(super) fn cut_tail(mix: &mut [f32], prev_at: usize, prev: &[f32], cut: usize) {
    if cut <= prev_at {
        return;
    }
    for (k, s) in prev.iter().enumerate().skip(cut.saturating_sub(prev_at)) {
        let into = prev_at + k - cut;
        if let Some(m) = mix.get_mut(prev_at + k) {
            *m -= s * cut_removed(into);
        }
    }
}

/// Шкала проекта для окна: каждый блок, что войдёт в экспорт, с началом и концом в секундах (по дублю или, пока его
/// нет, по оценке длины текста) и перекрытием с тем из прежних, что звучит дольше всех; перебивание, что обрывает
/// предыдущую реплику, укорачивает её.
pub fn timeline(project: &SpeechProject) -> Vec<Value> {
    timeline_with(project, None)
}

/// The same, with the takes' audio at hand: a take made before `tidy_pauses` is measured as the pause-preserving export
/// will trim it, instead of estimating the written pauses of the text, so the window and the export agree exactly. A take
/// the measurement needs but cannot read is an error, not a silent estimate: the window shows why its timeline changed.
pub fn timeline_for(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Result<Vec<Value>, String> {
    if !project.settings.tidy_pauses {
        return Ok(timeline(project));
    }
    let mut measured = BTreeMap::new();
    for b in project.blocks().filter(|b| !b.hidden && !sp::says_nothing_in(project, b)) {
        let Some(take) = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)) else { continue };
        if take.cut.is_some() || take.tidy_pauses.is_some() || take.tidy.is_none() || !crate::text::markup::has_explicit_pause(&b.text) {
            continue;
        }
        let path = takes_dir(p, pid).join(&take.file);
        measured.insert(b.id.clone(), legacy_take_secs(&path).map_err(|e| format!("{}: {e}", path.display()))?);
    }
    Ok(timeline_with(project, Some(&measured)))
}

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

fn measured_legacy_takes() -> &'static std::sync::Mutex<std::collections::HashMap<TakeAudio, f64>> {
    static MEASURED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<TakeAudio, f64>>> =
        std::sync::OnceLock::new();
    MEASURED.get_or_init(Default::default)
}

fn legacy_take_secs(path: &Path) -> Result<f64, String> {
    let audio = take_audio(path)?;
    if let Some(secs) = measured_legacy_takes().lock().unwrap_or_else(|p| p.into_inner()).get(&audio).copied() {
        return Ok(secs);
    }
    let secs = pause_preserving_take_secs(path)?;
    let mut measured = measured_legacy_takes().lock().unwrap_or_else(|p| p.into_inner());
    measured.retain(|key, _| key.path != audio.path);
    if measured.len() >= 4096 {
        measured.clear();
    }
    measured.insert(audio, secs);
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
    for b in project.blocks().filter(|b| !b.hidden && !sp::says_nothing_in(project, b)) {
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
    export_problems(p, pid, project, project.blocks())
}

fn export_problems<'a>(p: &SpeechPaths, pid: &str, project: &SpeechProject, blocks: impl Iterator<Item = &'a Block>) -> Vec<Value> {
    let keys = keys(p, project);
    blocks
        .filter_map(|b| {
            let key = keys.get(&b.id).cloned().unwrap_or_default();
            match sp::status(project, b, &key) {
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
            let state = sp::status(project, b, &key);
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
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![old.n])]), true, false, progress)?;
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.takes.iter().find(|t| t.n == old.n).cloned().ok_or_else(|| t!("speech-fix-no-take"))?;
    let qc = old.qc.clone().unwrap_or_default();
    let models = RenderModels::capture(p, &[project.engine_of(&b)]);
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    let current_key = block_key_at(p, &project, &b, &compiled, Some(&models));
    let stale_take = !take_is_current_for_fix(&old, &current_key);
    if qc.ok() && !stale_take {
        super::storage::edit_checked(&p.workspace, pid, |fresh| {
            if !render_current(p, fresh, &b, &current_key)? || b.active != Some(old.n) {
                return Err(t!("speech-fix-changed"));
            }
            if b.error.as_ref().is_some_and(|e| e.key == current_key) {
                fresh.block_mut(id).unwrap().error = None;
            }
            Ok(())
        })?;
        return Ok(json!({ "mode": "none", "take": old.n, "passed": true }));
    }
    let lang = crate::text::prep::block_lang(&b.text, project.lang_of(&b));
    let pauses = stx::written_pause(&b.text);
    // what the plan is made from, checked again when the patch is committed: a concurrent edit between the planning and the
    // commit must not key a patch to words or a take the check and the spliced sound never came from
    let key = current_key;
    let planned = patch_source(&b, &key, &old);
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
    // only the pause written after the last words excuses a tail: a pause between the sentences is no reason to keep the
    // silence after the end, and a gap is judged by the pause written at its own boundary
    let mut plan = crate::speech::take_fix::plan_projected(&b.text, &projected, &lang, &qc, old.duration, pauses.trailing_s);
    if stale_take {
        plan.whole = true;
        plan.edits.clear();
    }
    // the check judged the sound against the block's own projection: a sentence prepared alone may be given words the
    // block was not (a rule anchored to the block's start, a label only a line's start has), and voicing it alone would
    // say words the checked take never did — such a repair is the whole block voiced again. A plan that only cuts the
    // existing sound does not depend on those sentence words and is kept.
    if projection_mismatch_needs_whole(&projected, &whole, &plan.edits) {
        plan.whole = true;
        plan.edits.clear();
    }
    let n = if plan.whole || plan.edits.is_empty() {
        let first = RenderPlan { project: &project, block: &b, compiled: &compiled, key: key.clone() };
        let made = voice_block(p, pid, id, 1, "patch", Some(first), Some(&models), &mut BTreeMap::from([(id.to_string(), b.clone())]), progress)?;
        *made.first().ok_or_else(|| t!("speech-fix-no-take"))?
    } else {
        let mut pieces = std::collections::BTreeMap::new();
        let mut revived_pauses = BTreeMap::new();
        for e in &plan.edits {
            if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e {
                progress(json!({ "type": "progress", "stage": "speech_fix", "msg": t!("speech-fix-sentence", n = (*sentence + 1) as i64), "pct": 20 }));
                let mut one = b.clone();
                one.text = plan.sentences[*sentence].clone();
                let (samples, _, synthesized) = synth_block(p, pid, &project, &one, old.n, None, Some(&models))?;
                let (mut piece, _) = crate::audio::trim::trim_edges(&samples, SR);
                // the written pause after the last words belongs to the take's text: replacing the last sentence through
                // the end of the take must keep it, or the recheck subtracts silence the spliced audio no longer carries
                let trailing = if *sentence + 1 == plan.sentences.len() { pauses.trailing_s.max(0.0) } else { 0.0 };
                if trailing > 0.0 {
                    piece.extend(std::iter::repeat_n(0.0, (SR as f64 * trailing) as usize));
                }
                revived_pauses.insert(*sentence, revived_pause_record(&synthesized, trailing));
                pieces.insert(*sentence, piece);
            }
        }
        let tmp = tempfile::Builder::new().prefix("fix-").tempdir().map_err(|e| e.to_string())?;
        let wav = tmp.path().join("take.wav");
        crate::audio::media::extract_audio(&takes_dir(p, pid).join(&old.file), &wav, SR, 1)?;
        let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
        let out = crate::speech::take_fix::splice(&x, sr, &plan.edits, &pieces);
        // the patch's sound carries the predecessor's inserted silence less what its cuts took away, plus what a
        // sentence voiced again puts back
        let (surviving, surviving_inner) = patch_record(&x, sr, &old, &b.text, &plan, &revived_pauses)?;
        commit_patch(p, pid, id, &planned, &out, surviving, surviving_inner)?
    };
    let mut expected = BTreeMap::from([(id.to_string(), crate::speech::load(&p.workspace, pid)?.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-fix-changed"))?)]);
    let outcome = check_run(p, pid, &BTreeMap::from([(id.to_string(), vec![n])]), true, false, &mut expected, progress)?;
    if !outcome.checked.contains_key(id) { return Err(t!("speech-fix-changed")); }
    let failed = outcome.failed;
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, c.issues.len());
    let kept = super::storage::edit_checked(&p.workspace, pid, |fresh| {
        if !render_current(p, fresh, &expected[id], &key)? { return Err(t!("speech-fix-changed")); }
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-fix-changed"))?;
        let new = block.takes.iter().find(|t| t.n == n).and_then(|t| t.qc.clone()).unwrap_or_default();
        if !stale_take && block.active == Some(n) && may_adopt_check_result(block, Some(n)) && rank(&new) > rank(&qc) {
            block.active = Some(old.n);
        }
        if block.review != "approved" && (block.active == Some(n) || block.active == Some(old.n)) {
            block.error = error_for_active(block, &key);
        }
        Ok(Some(block.active))
    })?;
    if let Some(kept) = kept {
        let mode = if plan.whole || plan.edits.is_empty() { "whole" } else { "patch" };
        let sentences: Vec<usize> = plan.edits.iter().filter_map(|e| if let crate::speech::take_fix::Edit::Revoice { sentence, .. } = e { Some(sentence + 1) } else { None }).collect();
        let cuts = plan.edits.iter().filter(|e| matches!(e, crate::speech::take_fix::Edit::Cut { .. })).count();
        return Ok(json!({ "mode": mode, "take": n, "active": kept, "passed": kept_passed(kept, n, &failed, &qc), "sentences": sentences, "cuts": cuts }));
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

/// The prepared form of the phrase a fragment replaces, cut out of the preparation of the corrected block: a number's
/// gender, for one, is read from the word after it (`2 стола` is `два`, `2 книги` is `две`), so the phrase voiced alone
/// could be read otherwise than the block's text asks. `None` when preparing the block changes nothing, so the phrase
/// reads the same alone. An error when the phrase cannot be cut out of the block's preparation: a safe refusal instead
/// of voicing a reading the saved text does not ask for.
/// The voice a block's text is prepared for: a cloud engine's resolved provider voice (the one `synth_block_cloud` passes
/// to the preparation), not the library or cast name the block keeps.
fn effective_voice(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<Option<String>, String> {
    let own = project.engine_of(b);
    if own == "google" {
        Ok(Some(crate::app::google::setup(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?.voice))
    } else if own == "openrouter" {
        Ok(Some(crate::app::voice_synthesis::model_and_voice(&p.models_root, &project.settings.cloud_model, &project.settings.cloud_voice)?.1))
    } else if crate::engines::is_cloud(own) {
        Ok(Some(cloud_value_voice(project).into()))
    } else {
        Ok(project.voice_of(b))
    }
}

/// The prepared form of the phrase a fragment replaces, cut out of the preparation of the corrected block: a number's
/// gender, for one, is read from the word after it (`2 стола` is `два`, `2 книги` is `две`), so the phrase voiced alone
/// could be read otherwise than the block's text asks. An error when the phrase cannot be cut out of the block's
/// preparation or the block's own preparation of the retained part changed: a safe refusal instead of voicing a reading
/// the saved text does not ask for. The phrase is always returned prepared, even when the block's preparation changes
/// nothing, so the isolated phrase is never prepared again — a rule anchored to the whole text would match it alone.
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
    let Some(rel) = first_spoken_char(&suffix) else { return true };
    let after_new = from + phrase.chars().count();
    outgoing(text, to + rel) == outgoing(new_text, after_new + rel)
}

fn first_spoken_char(text: &str) -> Option<usize> {
    crate::text::markup::visible_chars(text)
        .into_iter()
        .find_map(|(ch, source_at)| ch.is_alphanumeric().then_some(source_at))
}

/// What a fragment takes from the block's preparation: the phrase to voice as the corrected block reads it, the prepared
/// words of the original block (what the check compared the take with, each with the source chars it stands for), and
/// where the phrase begins in the prepared original, whose delivery it inherits.
#[derive(Debug)]
struct PreparedFragment {
    spoken: String,
    words: Vec<take_fix::PreparedWord>,
    original: String,
    at: usize,
}

fn prepared_in_context(p: &SpeechPaths, project: &SpeechProject, b: &Block, from: usize, to: usize, new_text: &str) -> Result<PreparedFragment, String> {
    let lang = project.lang_of(b);
    let stress = project.settings.auto_stress && crate::engines::stress::is_russian(&b.text, lang);
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    let voice = effective_voice(p, project, b)?;
    let prepare = |text: &str| {
        preparation::prepare_compiled(text, &prep_opts(p, project, project.lang_of(b), project.engine_of(b), voice.as_deref(), &[], stress), &compiled)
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
    if let Some(rel) = first_spoken_char(&tail) {
        let tail_chars = tail.chars().count();
        let old_at = old_full.chars().count() - tail_chars + rel;
        let new_at = full.chars().count() - tail_chars + rel;
        if outgoing(&old_full, old_at) != outgoing(&full, new_at) {
            return Err(t!("speech-fragment-context"));
        }
    }
    // the prepared projection of the block: the words the check compares the take with, each keeping the source chars it
    // stands for, so an expansion stays with the word it expands
    let words = take_fix::prepared_words(&old_full, &b.text);
    // The isolated phrase inherits delivery from the corrected block at the splice point.
    let phrase_text = &full[head.len()..full.len() - tail.len()];
    let at = first_spoken_char(phrase_text).map(|rel| head.chars().count() + rel).unwrap_or(head.chars().count());
    Ok(PreparedFragment { spoken: phrase_text.to_string(), words, original: full, at })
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
    if take_fix::replace_chars(&b.text, from, to, phrase).is_none() {
        return Err(t!("speech-fragment-bad-range"));
    }
    if phrase.trim().is_empty() {
        return Err(t!("speech-fragment-empty"));
    }
    // the take's audio goes word by word: a phrase that cuts through a word replaces the whole word
    let (from, to, phrase) = take_fix::whole_selection(&b.text, from, to, phrase);
    // the chars the offsets were measured on and the take they are put into: both must still be these at the commit
    let origin_text = b.text.clone();
    let was_review = (b.review.clone(), b.approved_take, b.approved_take_inferred);
    let old = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    let old_key = old.key.clone();
    let models = RenderModels::capture(p, &[project.engine_of(&b)]);
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    if old_key != block_key_at(p, &project, &b, &compiled, Some(&models)) {
        return Err(t!("speech-fragment-stale"));
    }
    if !old.qc.as_ref().is_some_and(|c| c.text_checked) || old.qc.as_ref().is_none_or(|c| c.timed.is_empty()) {
        progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-checking"), "pct": 10 }));
        check_takes(p, pid, &BTreeMap::from([(id.to_string(), vec![old.n])]), true, false, progress)?;
    }
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = project.blocks().find(|b| b.id == id).cloned().ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let old = b.takes.iter().find(|t| t.n == old.n).cloned().ok_or_else(|| t!("speech-fragment-no-take"))?;
    // the re-check may have taken a moment: a text or take changed meanwhile would move the chars the phrase replaces
    if b.text != origin_text || b.active != Some(old.n) || old.key != old_key {
        return Err(t!("speech-fragment-edited"));
    }
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    if block_key_at(p, &project, &b, &compiled, Some(&models)) != old_key {
        return Err(t!("speech-fragment-edited"));
    }
    let qc = old.qc.clone().unwrap_or_default();
    let new_text = take_fix::replace_chars(&b.text, from, to, &phrase).ok_or_else(|| t!("speech-fragment-bad-range"))?;
    // what the block's own preparation makes of these words: the prepared original is what the check compared the take
    // with, and the delivery in force there is what the phrase inherits
    let prepared = prepared_in_context(p, &project, &b, from, to, &new_text)?;
    let (a, z) = match take_fix::span(&b.text, &prepared.words, &qc, old.duration, from, to) {
        take_fix::Span::Time(a, z) => (a, z),
        take_fix::Span::NoWords => return Err(t!("speech-fragment-no-words")),
        take_fix::Span::Shared => return Err(t!("speech-fragment-shared-word")),
    };
    // a selection of the whole take leaves none of its audio: the old guard flaws describe sound that is gone
    let replaced_all = a <= 0.01 && z >= old.duration - 0.01;
    progress(json!({ "type": "progress", "stage": "speech_fragment", "msg": t!("speech-fragment-voicing"), "pct": 20 }));
    let mut one = b.clone();
    // the phrase is spliced into the take and the assembled take is fitted to the cue below: fitting this phrase alone
    // would compress it twice and the saved take would report only the second stretch
    one.start = None;
    one.end = None;
    // the tempo standing where the words were is no char of the phrase: voiced alone it would play at normal speed beside
    // the slow take it is spliced into, so the piece is voiced under the rate it stood under; a Drama delivery scope
    // (`<whisper>…</whisper>`) around the words is the same: the phrase alone would lose the delivery the block asks for
    let rate = crate::text::markup::rate_at(&prepared.original, prepared.at);
    let engine = project.engine_of(&b);
    let drama = engine == crate::engines::models::DRAMA_TTS;
    let higgs_tags = if engine == crate::engines::acpp::HIGGS { crate::text::adapter::sentence_tags_at(&prepared.original, prepared.at) } else { Vec::new() };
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
    let attempt = next_take_number(&b)?;
    let (samples, _, voiced) = synth_block(p, pid, &project, &one, attempt, Some(&voiced_text), Some(&models))?;
    // the source take's audio may already be accelerated: the fresh phrase must sound at the same pace beside it, and only
    // the rest of the configured cap is left to the fit below — a replacement of the whole take brings no history
    let already = if replaced_all || old.fit_stretch < 0.92 { 1.0 } else { old.fit_stretch };
    let tmp = tempfile::Builder::new().prefix("fragment-").tempdir().map_err(|e| e.to_string())?;
    let wav = tmp.path().join("take.wav");
    crate::audio::media::extract_audio(&takes_dir(p, pid).join(&old.file), &wav, SR, 1)?;
    let (x, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let piece = keep_edge_pauses(crate::audio::trim::trim_edges(&samples, SR).0, edge_lead, edge_tail, SR);
    // the source take was written at its engine tempo and then stretched: a phrase put beside the retained audio must get
    // both; a replacement of the whole take has no retained audio and starts from the normal tempo with a fresh fit
    let source_pace = if replaced_all { 1.0 } else { old.native_speed.max(1.0) * already };
    let piece = if (source_pace - 1.0).abs() > 1e-6 { at_rate(&piece, source_pace)? } else { piece };
    let piece_secs = piece.len() as f64 / sr as f64;
    let edits = [take_fix::Edit::Revoice { sentence: 0, from: a, to: z }];
    let out = take_fix::splice(&x, sr, &edits, &BTreeMap::from([(0usize, piece)]));
    // a take trimmed at its edges keeps that trim: its ends move with the splice's length change; the trim the block has
    // now is taken under the commit lock, since another window may have moved the edges while the phrase was voiced
    let delta = out.len() as f64 / sr as f64 - x.len() as f64 / sr as f64;
    let fit_cut = take_fix::cut_after_splice(old.cut, a, z, piece_secs, delta);
    // a longer phrase can take the block out of its cue: fit the take that comes out, measured over the part the trim
    // keeps rather than over the audio it hides
    let out_secs = out.len() as f64 / sr as f64;
    let clip = fit_cut.map_or(out_secs, |[a, z]| (z.min(out_secs) - a.max(0.0)).max(0.05));
    let fitted_boundaries = cue_boundary_snapshot(&project, &b);
    let fitted = fit_to_cue_clip(&project, &b, out, clip, already)?;
    let stretch = fitted.stretch;
    let out = fitted.samples;
    let (n, candidate) = super::storage::edit_checked(&p.workspace, pid, |fresh| {
        // the key names the text, voice, direction, engine and params the take was voiced with: any of them changed
        // meanwhile and this fragment is not the block's to overwrite
        let current_key = current_key(p, fresh, id)?;
        let probe = {
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            if !fragment_on_same_take(block, &current_key, &origin_text, &old)
                || (block.review.clone(), block.approved_take, block.approved_take_inferred) != was_review || block.pinned != b.pinned {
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
        if cue_boundary_snapshot(fresh, &probe) != fitted_boundaries {
            return Err(t!("speech-fragment-edited"));
        }
        let cut = fit_cut.map(|[a, z]| [a / stretch, z / stretch]);
        let n = add_take(fresh, p, pid, id, &old, &out, sr, key.clone(), "fragment", new_text.clone(), Some(&voiced.flawed), !replaced_all)?;
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
        if block.active == Some(n) {
            block.text = new_text.clone();
        }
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
            block.approved_take = None;
            block.approved_take_inferred = false;
        }
        Ok((n, block.clone()))
    })?;
    let mut expected = BTreeMap::from([(id.to_string(), candidate)]);
    // A failed check must restore the text and active take together; for pinned blocks the old pair stayed active already.
    let qc_outcome = match check_run(p, pid, &BTreeMap::from([(id.to_string(), vec![n])]), true, false, &mut expected, progress) {
        Ok(outcome) if outcome.skipped.iter().any(|skipped| skipped == id) => {
            let candidate_key = key_for_text(p, &project, &b, &new_text);
            if let Err(undo) = rollback_fragment_candidate(p, pid, id, n, &old, &candidate_key, &new_text, &origin_text, &was_review) {
                return Err(format!("{}; fragment rollback failed: {undo}", t!("speech-fragment-edited")));
            }
            return Err(t!("speech-fragment-edited"));
        }
        Ok(outcome) => outcome,
        Err(e) => {
            let candidate_key = key_for_text(p, &project, &b, &new_text);
            if let Err(undo) = rollback_fragment_candidate(p, pid, id, n, &old, &candidate_key, &new_text, &origin_text, &was_review) {
                return Err(format!("{e}; fragment rollback failed: {undo}"));
            }
            return Err(e);
        }
    };
    let rank = |c: &crate::audio::qc::Check| (!c.ok(), c.wer, c.issues.len());
    // the take the block sounds with after this job: what its saved (guard-marked) check says, not the raw check
    // `check_takes` names a failed block by, so a guard flaw keeps the fragment from passing

    let kept = super::storage::edit_checked(&p.workspace, pid, |fresh| {
        let (_, checked_key) = qc_outcome.checked.get(id).ok_or_else(|| t!("speech-fragment-edited"))?;
        if !render_current(p, fresh, &expected[id], checked_key)? {
            return Err(t!("speech-fragment-edited"));
        }
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-fragment-edited"))?;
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
            block.approved_take = None;
            block.approved_take_inferred = false;
        } else if block.active == Some(old.n) {
            (block.review, block.approved_take, block.approved_take_inferred) = was_review.clone();
        }
        let active_key = current_key(p, fresh, id)?;
        let block = fresh.block_mut(id).ok_or_else(|| t!("speech-fragment-edited"))?;
        block.error = error_for_active(block, &active_key);
        Ok(Some((block.active, stayed_passed(block))))
    })?;
    if let Some((kept, passed)) = kept {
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

fn rollback_fragment_candidate(
    p: &SpeechPaths,
    pid: &str,
    id: &str,
    made: u32,
    old: &Take,
    made_key: &str,
    new_text: &str,
    origin_text: &str,
    review: &(String, Option<u32>, bool),
) -> Result<(), String> {
    crate::speech::edit(&p.workspace, pid, |fresh| {
        let candidate_is_current = fresh.blocks().find(|block| block.id == id).is_some_and(|block| {
            block.takes.iter().any(|take| {
                take.n == made
                    && take.file == format!("{id}-{made}.flac")
                    && take.key == made_key
                    && take.text == new_text
                    && take.source == "fragment"
            }) && block.takes.iter().any(|take| take.n == old.n && take.file == old.file && take.key == old.key)
        });
        if let Some(block) = fresh.block_mut(id) {
            if candidate_is_current
                && block.active == Some(made)
                && block.text == new_text
                && block.pinned.is_none()
                && block.review.is_empty()
                && block.approved_take.is_none()
                && !block.approved_take_inferred
            {
                block.active = Some(old.n);
                block.text = origin_text.to_string();
                (block.review, block.approved_take, block.approved_take_inferred) = review.clone();
            }
        }
    })
}

/// Whether the take the block sounds with passed its saved check — the guard-marked one `check_takes` writes, so a
/// defect the voicing guard reported keeps the take from counting as clean.
fn stayed_passed(block: &Block) -> bool {
    block.active.and_then(|k| block.takes.iter().find(|t| t.n == k)).and_then(|t| t.qc.clone()).unwrap_or_default().ok()
}

/// What `mark_checked` keeps of a block after a take was made beside its active one and checked: the failures of the new
/// take when it became the active one, else the state of the take that stayed — reverted to a healthy take, the block is
/// not marked failed.
#[cfg(test)]
fn still_failed(kept: Option<u32>, made: u32, failed: &[String], id: &str, stayed: &crate::audio::qc::Check) -> Vec<String> {
    if kept == Some(made) {
        failed.to_vec()
    } else if stayed.ok() {
        Vec::new()
    } else {
        vec![id.to_string()]
    }
}

/// Whether the take the block sounds with after that check passed it.
fn kept_passed(kept: Option<u32>, made: u32, failed: &[String], stayed: &crate::audio::qc::Check) -> bool {
    if kept == Some(made) {
        failed.is_empty()
    } else {
        stayed.ok()
    }
}

/// The take of the active one's sound with `out` written beside it: numbered, keyed for the text it was voiced for, made
/// active unless the block is pinned. `flawed` is the phrase's own defect list when the sound is a new one (the fragment's
/// phrase); its defects are added to the old take's, whose audio the take still carries — unless `inherit_flaws` is false
/// because the whole old take was replaced and none of its sound stays.
fn add_take(fresh: &mut SpeechProject, p: &SpeechPaths, pid: &str, id: &str, old: &Take, out: &[f32], sr: u32, key: String, source: &str, text: String, flawed: Option<&[String]>, inherit_flaws: bool) -> Result<u32, String> {
    let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let n = next_take_number(block)?;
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
    take.alignment = None;
    take.created = sp::now();
    take.qc = None;
    take.cut = None;
    take.tidy = None;
    take.tidy_pauses = None;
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
    take.spoken.clear();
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

fn synth_ref_limit(p: &SpeechPaths, engine: &str) -> f64 {
    let limit = ref_limit(&p.models_root);
    if engine == crate::engines::qwen_tts::ENGINE_STRESS { limit.min(crate::engines::qwen_tts::STRESS_REF_SECS) } else { limit }
}

fn usable_continuation<'a>(project: &'a SpeechProject, block: &Block, limit: f64) -> Option<(&'a Block, &'a Take)> {
    sp::continuation_source(project, block).filter(|(_, take)| take.duration > 0.5 && take.duration <= limit + 0.5)
}

fn ensure_clone_transcript(p: &crate::voices::VoicePaths, voice: &str, lang: &str) -> Result<(), String> {
    if crate::voices::read_transcript(&p.voices_dir, voice).is_none_or(|text| text.trim().is_empty()) {
        crate::voices::transcribe_in(p, voice, lang, &|_| {})?;
    }
    Ok(())
}

fn prepare_comparison_voice(
    p: &SpeechPaths, project: &SpeechProject, block: &Block, matching: bool,
    ensure: impl FnOnce(&crate::voices::VoicePaths, &str, &str) -> Result<(), String>,
) -> Result<(), String> {
    let engine = project.engine_of(block);
    let Some(voice) = project.voice_of(block) else { return Ok(()) };
    if matching || block.match_previous || crate::engines::is_cloud(engine)
        || block.own_ref.as_ref().is_some_and(|reference| !reference.file.is_empty())
        || preset_of(engine, Some(&voice)).is_some() {
        return Ok(());
    }
    if let Some(manifest) = crate::engines::get(engine) {
        if manifest.clone == "none" && !manifest.presets.is_empty()
            || manifest.continuation && usable_continuation(project, block, synth_ref_limit(p, engine)).is_some() {
            return Ok(());
        }
    }
    let paths = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
    ensure(&paths, &voice, project.lang_of(block))
}

fn director_render(project: &mut SpeechProject, source: &Block, voice: Option<&str>, rate: Option<f64>) -> Result<Block, String> {
    let mut render = if voice.is_some() {
        let engine = project.engine_of(source).to_string();
        comparison_render(project, source, &engine, voice)?
    } else {
        source.clone()
    };
    if let Some(rate) = rate {
        render.text = format!("[rate:{rate}] {}", render.text);
    }
    Ok(render)
}

fn comparison_render(project: &mut SpeechProject, source: &Block, engine: &str, voice: Option<&str>) -> Result<Block, String> {
    let mut render = source.clone();
    render.params = Some(project.params_of(source).clone());
    render.engine = Some(engine.into());
    render.voice = project.voice_of(source);
    if let Some(name) = voice {
        render.voice = Some(if preset_of(engine, Some(name)).is_some() { name.into() } else { crate::voices::check_name(name)? });
    }
    // A sample hidden behind a link must not become the voice of the other engine.
    if voice.is_some() || (source.match_previous && engine != project.engine_of(source)) {
        project.settings.continuation = false;
        render.own_ref = None;
        render.match_previous = false;
    }
    if project.settings.one_voice {
        project.settings.voice = render.voice.clone();
        project.settings.engine = engine.into();
    }
    Ok(render)
}

/// A take of block `id` by each side of a blind comparison: the engine and voice set on a copy of the block, the take
/// kept beside the others and the active one left as it was; the answer is the take of each side in order.
pub fn ab_takes(p: &SpeechPaths, pid: &str, id: &str, sides: &[sp::AbSide], progress: &dyn Fn(Value)) -> Result<Value, String> {
    if sides.len() != 2 {
        return Err(t!("speech-ab-two"));
    }
    for side in sides {
        if crate::engines::is_cloud(&side.engine) || crate::engines::get(&side.engine).is_none() {
            return Err(t!("speech-ab-engine", engine = side.engine.clone()));
        }
    }
    let original = crate::speech::load(&p.workspace, pid)?;
    let source = original.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
    let first = next_take_number(source)?;
    let second = first.checked_add(1).ok_or_else(|| t!("speech-take-limit"))?;
    for side in sides {
        crate::jobs::check_cancelled()?;
        let mut project = original.clone();
        let b = comparison_render(&mut project, source, &side.engine, side.voice.as_deref())?;
        prepare_comparison_voice(p, &project, &b, false, ensure_clone_transcript)?;
    }
    let work = tempfile::tempdir_in(p.workspace.join(pid)).map_err(|e| e.to_string())?;
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &original.dictionary)?;
    let models = RenderModels::capture(p, &[original.engine_of(source), &sides[0].engine, &sides[1].engine]);
    let source_key = block_key_at(p, &original, source, &compiled, Some(&models));
    let mut takes = Vec::new();
    for (i, side) in sides.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        progress(json!({ "type": "progress", "stage": "speech_ab", "msg": t!("speech-ab-side", n = (i + 1) as i64), "pct": (i * 50) as i64 }));
        let mut project = original.clone();
        let b = comparison_render(&mut project, source, &side.engine, side.voice.as_deref())?;
        let key = block_key_at(p, &project, &b, &compiled, Some(&models));
        let attempt = [first, second][i];
        let (samples, _, mut take) = synth_block_input(p, pid, &project, &b, attempt, &compiled, None, None, Some(&models))?;
        take.n = attempt;
        take.file = format!("ab-{}.flac", uuid::Uuid::new_v4().simple());
        let path = work.path().join(&take.file);
        write_flac(&samples, &path)?;
        take.bytes = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        take.key = key;
        take.source = "ab".into();
        takes.push(take);
    }
    // A blind comparison has a single source snapshot. Publish both recordings together.
    super::storage::with_writer(&p.workspace, pid, || {
        let mut project = super::storage::load(&p.workspace, pid)?;
        let fresh = &mut project;
        publish_comparison(work.path(), &takes_dir(p, pid), &takes, || {
            crate::jobs::check_cancelled()?;
            if !render_current(p, fresh, source, &source_key)? {
                return Err(t!("speech-fragment-edited"));
            }
            for (side, take) in sides.iter().zip(&takes) {
                let mut check = fresh.clone();
                let probe = comparison_render(&mut check, source, &side.engine, side.voice.as_deref())?;
                if block_key(p, &check, &probe)? != take.key {
                    return Err(t!("speech-fragment-edited"));
                }
                if let Some(info) = &take.alignment {
                    if !alignment::current(p, pid, &check, &probe, info)? {
                        return Err(t!("director-review-changed"));
                    }
                }
            }
            let block = fresh.block_mut(id).ok_or_else(|| t!("speech-no-block", id = id.to_string()))?;
            block.takes.extend(takes.iter().cloned());
            crate::jobs::check_cancelled()?;
            super::storage::save(&p.workspace, pid, fresh)
        })
    })?;
    Ok(json!({ "takes": [first, second] }))
}

fn publish_comparison(work: &Path, dir: &Path, takes: &[Take], save: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut published = Vec::new();
    let result = (|| {
        for take in takes {
            let target = dir.join(&take.file);
            let staged = tempfile::TempPath::try_from_path(work.join(&take.file)).map_err(|e| e.to_string())?;
            staged.persist_noclobber(&target).map_err(|e| e.to_string())?;
            published.push(target);
        }
        save()
    })();
    if let Err(mut error) = result {
        for path in published {
            if let Err(rollback) = std::fs::remove_file(&path) {
                error.push_str(&format!("; rollback {}: {rollback}", path.display()));
            }
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn mark_checked(p: &SpeechPaths, pid: &str, checked: &[String], failed: &[String]) -> Result<(), String> {
    mark_checked_when(p, pid, checked, failed, None)
}

/// Mark a check on the blocks whose active take, text and synthesis key are still the checked ones: a take another window
/// chose or a script it changed meanwhile keeps the block's status to itself, and the check and the status write are one
/// transaction.
#[cfg(test)]
pub(crate) fn mark_checked_if_active(p: &SpeechPaths, pid: &str, checked: &[String], failed: &[String], only_active: u32, checked_text: &str, checked_key: &str) -> Result<(), String> {
    mark_checked_when(p, pid, checked, failed, Some((only_active, checked_text.to_string(), checked_key.to_string())))
}

#[cfg(test)]
fn mark_checked_when(p: &SpeechPaths, pid: &str, checked: &[String], failed: &[String], only: Option<(u32, String, String)>) -> Result<(), String> {
    if checked.is_empty() {
        return Ok(());
    }
    super::storage::edit_checked(&p.workspace, pid, |fresh| {
        let selected: HashSet<_> = checked.iter().collect();
        let failed: HashSet<_> = failed.iter().collect();
        let compiled = pron_dict::compiled_with_global(&p.repo_root, &fresh.dictionary)?;
        let keys = keys_for_blocks(p, fresh, fresh.blocks().filter(|b| selected.contains(&b.id)), &compiled, preparation::voice_tags, true);
        for id in checked {
            let key = keys.get(id).cloned().unwrap_or_default();
            let Some(block) = fresh.block_mut(id) else { continue };
            if only.as_ref().is_some_and(|(n, text, checked_key)| block.active != Some(*n) || block.text != *text || key != *checked_key) {
                continue;
            }
            if !failed.contains(id) {
                if block.error.as_ref().is_some_and(|e| e.key == key) {
                    block.error = None;
                }
                continue;
            }
            let qc = block.active.and_then(|n| block.takes.iter().find(|t| t.n == n)).and_then(|t| t.qc.clone()).unwrap_or_default();
            block.error = Some(sp::BlockError { key, text: check_error_text(&qc) });
        }
        Ok(())
    })
}

/// The block error the active take's saved check deserves: `None` for a take that passed or has no saved check, the
/// failure message for one that did not. The rollback of a kept recording re-derives the block's status from the fallback
/// take it selected, so a fallback that failed its check is not left ready and exportable.
pub(crate) fn error_for_active(block: &Block, key: &str) -> Option<sp::BlockError> {
    let Some(qc) = block.active.and_then(|n| block.takes.iter().find(|t| t.n == n)).and_then(|t| t.qc.clone()) else {
        return None;
    };
    if qc.ok() {
        None
    } else {
        Some(sp::BlockError { key: key.to_string(), text: check_error_text(&qc) })
    }
}

/// The ready blocks' takes checked by recognition after the fact: those of `ids`, or every one not checked yet.
pub fn check_ready(p: &SpeechPaths, pid: &str, ids: Option<&[String]>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let selected = ids.map(|ids| ids.iter().collect::<HashSet<_>>());
    let compiled = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    let mut key_for = key_calculator(p, &project, &compiled, preparation::voice_tags, None);
    let sources = sp::continuation_index(&project);
    let made: BTreeMap<String, Vec<u32>> = project
        .blocks()
        .filter(|b| selected.as_ref().is_none_or(|ids| ids.contains(&b.id)))
        .filter_map(|b| {
            let key = key_with_current_source(b, |b| sources.get(b.id.as_str()).copied(), &mut key_for);
            let take = voiced(b, sp::status(&project, b, &key), &key)?;
            (ids.is_some() || !take.qc.as_ref().is_some_and(|c| c.text_checked)).then(|| (b.id.clone(), vec![take.n]))
        })
        .collect();
    let mut expected = project.blocks().filter(|b| made.contains_key(&b.id)).map(|b| (b.id.clone(), b.clone())).collect();
    let outcome = if made.is_empty() { CheckOutcome { failed: Vec::new(), skipped: Vec::new(), checked: BTreeMap::new() } } else { check_run(p, pid, &made, true, true, &mut expected, progress)? };
    let accepted: Vec<String> = outcome.checked.keys().cloned().collect();
    Ok(json!({ "checked": accepted.len(), "failed": outcome.failed, "skipped": outcome.skipped }))
}

/// What would go wrong voicing the project, found before voicing it: block by block, an `error` stops the block from
/// being voiced as written, a `warn` voices it but not all of it as the text says.
pub fn lint(p: &SpeechPaths, project: &SpeechProject) -> Vec<Value> {
    let entries = dictionary(p, project);
    let library = crate::voices::list(&p.voices_dir).0;
    let compiled = crate::text::pron_dict::compiled(&entries);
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
            None if engine.needs_voice && !speaks_own_ref(project, b) => issue(&b.id, "error", "no_voice", json!({ "engine": engine.name })),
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
        let opts = prep_opts(p, project, project.lang_of(b), engine_id, voice.as_deref(), &entries, false);
        let prepared = match preparation::prepare_compiled(&b.text, &opts, &compiled) {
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
    let selected_blocks = project.chapters.iter()
        .filter(|c| opts.chapter.as_ref().is_none_or(|id| &c.id == id))
        .flat_map(|c| c.blocks.iter());
    let check = export_problems(p, pid, &project, selected_blocks.clone());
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
    let blocks: Vec<&Block> = selected_blocks
        .filter(|b| !b.hidden && !sp::says_nothing_in(&project, b) && !skip_unvoiced.contains(&b.id))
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
    let acx = project.settings.loudness == "acx";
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
        let VoiceClip { samples, words } = voice_clip(&project, b, take, &takes_dir(p, pid).join(&take.file), &work.path().join(format!("{i}.wav")))?;
        if acx && opts.per_chapter && i > 0 && !project.settings.timeline && project.tracks.is_empty()
            && chapter_of[blocks[i - 1].id.as_str()] != chapter_of[b.id.as_str()] {
            let pause = blocks[i - 1].pause_ms.unwrap_or(0).max(0);
            mix.resize(mix.len() + (SR as i64 * pause / 1000) as usize, 0.0);
            placer.cursor = mix.len() as i64;
            placer.prev = None;
            prev_end = None;
            prev_audio = None;
        }
        let at = placer.place(b, take.fit_lead, samples.len());
        if let Some((prev_at, prev)) = prev_audio.as_ref().filter(|(pa, pv)| b.cut_previous && at > *pa && at < pa + pv.len()) {
            cut_tail(&mut mix, *prev_at, prev, at);
            if let Some(track) = stems.get_mut(&prev_speaker) {
                cut_tail(track, *prev_at, prev, at);
            }
            let cut = at as f64 / SR as f64;
            if let Some(c) = cues.last_mut() {
                c.1 = cut;
            }
            if let Some(t) = timed.last_mut() {
                t.1 = cut;
                t.4.retain(|w| w.1 < cut);
            }
            prev_end = Some(at);
        }
        if let Some(ci) = chapter_of.get(b.id.as_str()) {
            if chapter_starts.last().is_none_or(|(last, _)| last != ci) {
                chapter_starts.push((*ci, at as f64 / SR as f64));
            }
        }
        cues.push((at as f64 / SR as f64, (at + samples.len()) as f64 / SR as f64, b.speaker.clone(), crate::speech::text::visible(&b.text)));
        made.push((at as f64 / SR as f64, recipe_block(b, take)));
        let offset = at as f64 / SR as f64;
        let words = words.into_iter().map(|(word, a, z)| (word, offset + a, offset + z)).collect();
        timed.push((at as f64 / SR as f64, (at + samples.len()) as f64 / SR as f64, b.speaker.clone(), crate::speech::text::visible(&b.text), words));
        if mix.len() < at + samples.len() {
            mix.resize(at + samples.len(), 0.0);
        }
        if let Some((b_at, breath)) = planned_breath(project.settings.breaths, prev_end, at, i, &samples) {
            for (k, s) in breath.iter().enumerate() {
                mix[b_at + k] += *s;
            }
            if opts.stems {
                let track = stems.entry(b.speaker.clone()).or_default();
                if track.len() < at {
                    track.resize(at, 0.0);
                }
                for (k, s) in breath.iter().enumerate() {
                    track[b_at + k] += *s;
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
    let dual_mono = opts.format == "mp3" || (opts.format == "flac" && opts.quality.bits != Some(16));
    let mut final_stems = BTreeMap::<String, Vec<f32>>::new();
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
            (*a, z, if title.is_empty() { t!("speech-chapter-n", n = (ci + 1) as i64) } else { title.to_string() })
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
    let mut marks = Vec::new();
    let mut names = Vec::new();
    let mut output_names = std::collections::HashSet::new();
    let mut tag_problems: Vec<String> = Vec::new();
    for (k, (a, _)) in bounds.iter().enumerate() {
        let chapter_title = opts.per_chapter.then(|| chapters[k].2.clone());
        let number = if opts.per_chapter { chapter_starts[k].0 + 1 } else { k + 1 };
        let name = match &chapter_title {
            _ if !project.settings.export_name.is_empty() => {
                let chapter = chapter_title.clone().or_else(|| chapters.iter().find(|c| c.0 >= *a - 1e-6).map(|c| c.2.clone())).unwrap_or_default();
                fill_name(&project.settings.export_name, &[("project", &project.name), ("chapter", &chapter), ("n", &format!("{number:02}")), ("date", &today)])
            }
            Some(title) => format!("{number:02} {}", file_stem(&project.name, Some(title))),
            None if bounds.len() > 1 => format!("{base} ({})", t!("speech-part-n", n = (k + 1) as i64)),
            None => base.clone(),
        };
        let file = unique_export_name(&format!("{name}.{}", opts.format), &mut output_names);
        names.push((file, chapter_title));
    }
    let mut elapsed = 0.0;
    for (k, ((a, z), (file, chapter_title))) in bounds.iter().zip(names).enumerate() {
        crate::jobs::check_cancelled()?;
        let name = file.rsplit_once('.').expect("reserved audio extension").0;
        let from = ((a * SR as f64).round() as usize).min(mix.len());
        let to = ((z * SR as f64).round() as usize).min(mix.len());
        if to <= from { return Err(t!("speech-export-empty")); }
        let mut audio = if bounds.len() == 1 { std::mem::take(&mut mix) } else { mix[from..to].to_vec() };
        let before = opts.stems.then(|| audio.clone());
        let mut levelled = match loudness(&project.settings.loudness) {
            Some((i, tp, _)) => Some(crate::audio::loudness::level(&mut audio, SR, i, peak_for(&opts.format, tp), dual_mono)?),
            None => None,
        };
        let head = if acx { 0.8 } else { 0.0 };
        let report = if acx {
            crate::speech::acx::room_tone(&mut audio, SR, head, 2.0);
            let (report, gain) = crate::speech::acx::finish(&mut audio, SR, peak_for(&opts.format, crate::speech::acx::PEAK_MAX))?;
            if let Some(level) = &mut levelled { level.after += gain; }
            Some(report)
        } else {
            if project.settings.room_tone { crate::speech::acx::room_tone(&mut audio, SR, 0.0, 0.0); }
            None
        };
        if let Some(before) = before {
            let lead = (head * SR as f64) as usize;
            let gains = gain_envelope(&before, &audio[lead..]);
            for (speaker, track) in &stems {
                let out = final_stems.entry(speaker.clone()).or_default();
                let start = out.len();
                out.resize(start + audio.len(), 0.0);
                for (i, (sample, gain)) in track.iter().skip(from).zip(&gains).enumerate() {
                    out[start + lead + i] = sample * gain;
                }
            }
        }
        let duration = audio.len() as f64 / SR as f64;
        let within = |s: f64| s >= *a - 1e-6 && s < *z - 1e-6;
        let local = |s: f64| s - a + head;
        let part_chapters: Vec<_> = chapters.iter().filter(|c| within(c.0))
            .map(|(s, e, t)| (local(*s), if *e >= *z { duration } else { local(*e) }, t.clone())).collect();
        let part_cues: Vec<_> = cues.iter().filter(|c| within(c.0))
            .map(|(s, e, w, t)| (local(*s), local(*e), w.clone(), t.clone())).collect();
        let part_marks: Vec<_> = blocks.iter().zip(&cues).filter(|(_, c)| within(c.0))
            .map(|(b, c)| json!({"block":b.id, "start":local(c.0), "end":local(c.1)})).collect();
        for mark in &part_marks {
            marks.push(json!({"block":mark["block"], "start":elapsed + mark["start"].as_f64().unwrap(),
                "end":elapsed + mark["end"].as_f64().unwrap()}));
        }
        elapsed += duration;
        let part_timed: Vec<_> = timed.iter().filter(|t| within(t.0))
            .map(|(s, e, w, t, words)| (local(*s), local(*e), w.clone(), t.clone(),
                words.iter().map(|(x, ws, we)| (x.clone(), local(*ws), local(*we))).collect())).collect();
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
        let unfinished = tempfile::Builder::new().prefix(".encode-").suffix(&format!(".{}", opts.format))
            .tempfile_in(&exports).map_err(|e| e.to_string())?.into_temp_path();
        let encoded = (|| -> Result<(), String> {
            match opts.format.as_str() {
                // FLAC and MP3 as the music studios write them: libFLAC 24-bit and LAME from audio-post, tags by lofty
                "flac" | "mp3" if dual_mono => {
                    let fail = |e: String| format!("{}: {e}", target.display());
                    let mut file = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(&unfinished).map_err(|e| fail(e.to_string()))?;
                    if opts.format == "mp3" {
                        let (rate, kbps) = if acx { (44_100, MP3_KBPS) } else { (opts.quality.rate.unwrap_or(48_000), opts.quality.kbps.unwrap_or(MP3_KBPS)) };
                        let mut sink = std::io::BufWriter::new(&mut file);
                        audio_post::encode::mp3_dual_mono(&audio, SR, rate, kbps, &mut sink).map_err(|e| fail(e.to_string()))?;
                        std::io::Write::flush(&mut sink).map_err(|e| fail(e.to_string()))
                    } else {
                        audio_post::encode::flac_dual_mono(&audio, SR, opts.quality.rate.unwrap_or(SR), &mut file).map_err(|e| fail(e.to_string()))
                    }
                }
                _ => {
                    let joined = work.path().join(format!("part-{k}.wav"));
                    crate::audio::wavio::write_mono_f32(&joined, &audio, SR)?;
                    crate::audio::media::encode_audio_meta(&joined, &unfinished, &opts.format, acx, &meta, &opts.quality)
                }
            }
        })();
        encoded?;
        crate::jobs::check_cancelled()?;
        unfinished.persist(&target).map_err(|e| format!("{}: {e}", target.display()))?;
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
        std::fs::write(exports.join(&table), lines_csv(&rows, &chapters, *a - head)?).map_err(|e| format!("{table}: {e}"))?;
        let lyrics = format!("{name}.lrc");
        std::fs::write(exports.join(&lyrics), lrc(&part_timed)).map_err(|e| format!("{lyrics}: {e}"))?;
        subtitle_files.push(lyrics);
        let recipe = format!("{file}.recipe.json");
        let body = json!({
            "made_with": format!("Speech Studio {}", crate::app::service::app_version()),
            "project": project.name,
            "file": file,
            "export": { "format": opts.format, "quality": opts.quality, "chapter": opts.chapter, "part": (bounds.len() > 1).then_some(k + 1), "parts": bounds.len() },
            "settings": project.settings,
            "blocks": made.iter().filter(|m| within(m.0)).map(|(s, m)| { let mut m = m.clone(); m["start"] = json!(local(*s)); m }).collect::<Vec<_>>(),
        });
        std::fs::write(exports.join(&recipe), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{recipe}: {e}"))?;
        let timings = format!("{name}.timings.json");
        let timed_blocks = json!(part_timed.iter().map(|(s, e, who, text, words)| json!({ "start": s, "end": e, "speaker": who, "text": text, "words": words.iter().map(|(w, ws, we)| json!({ "word": w, "start": ws, "end": we })).collect::<Vec<_>>() })).collect::<Vec<_>>());
        let body = json!({ "file": file, "blocks": timed_blocks });
        std::fs::write(exports.join(&timings), serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?).map_err(|e| format!("{timings}: {e}"))?;
        let player = format!("{name}.player.html");
        std::fs::write(exports.join(&player), crate::speech::read_along::player_html(&project.name, &file, &timed_blocks)).map_err(|e| format!("{player}: {e}"))?;
        outputs.push(json!({ "file": file, "table": table, "subtitles": subtitles, "subtitle_files": subtitle_files, "timings": timings, "player": player, "recipe": recipe, "chapters": chapter_list, "path": target.to_string_lossy(), "duration": duration,
            "acx": report, "marks": part_marks, "lufs_before": levelled.map(|l| l.before), "lufs": levelled.map(|l| l.after) }));
    }
    let stems = final_stems;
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
    let acx_report = outputs.iter().find(|o| o["acx"]["passed"] == false).unwrap_or(&first)["acx"].clone();
    Ok(json!({ "manifest": manifest, "stems": stems_zip, "table": first["table"], "file": first["file"], "subtitles": first["subtitles"], "subtitle_files": first["subtitle_files"], "timings": first["timings"], "player": first["player"], "recipe": first["recipe"], "chapters": first["chapters"], "path": first["path"], "parts": if outputs.len() > 1 { Value::Array(outputs) } else { Value::Null }, "tag_problems": tag_problems, "acx": acx_report, "duration": elapsed, "marks": marks, "skipped": skip_unvoiced.len(), "lufs_before": first["lufs_before"], "lufs": first["lufs"] }))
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
            crate::audio::loudness::level(&mut samples, SR, target, peak_for(&opts.format, tp), false)?;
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
        "made_with": format!("Speech Studio {}", crate::app::service::app_version()),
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

fn unique_export_name(name: &str, used: &mut std::collections::HashSet<String>) -> String {
    let key = name.to_lowercase();
    if used.insert(key) {
        return name.to_string();
    }
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut suffix = 2;
    loop {
        let candidate = if extension.is_empty() { format!("{stem} ({suffix})") } else { format!("{stem} ({suffix}).{extension}") };
        if used.insert(candidate.to_lowercase()) {
            return candidate;
        }
        suffix += 1;
    }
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
mod take_check_matrix;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_cannot_commit_to_a_take_whose_transcript_changed() {
        let snapshot = Take { n: 3, file: "b-3.flac".into(), key: "k".into(), text: "The cat.".into(), source: "own".into(), ..Default::default() };
        let mut current = snapshot.clone();
        current.text = "The dog.".into();
        assert!(!same_take_check_source(&snapshot, &current));
        current = snapshot.clone();
        current.source = "synth".into();
        assert!(!same_take_check_source(&snapshot, &current));
        assert!(same_take_check_source(&snapshot, &snapshot));
    }

    #[test]
    fn cancelled_check_releases_each_batch_of_kept_audio() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("original.wav");
        crate::audio::wavio::write_mono_f32(&file, &vec![0.2; SR as usize], SR).unwrap();
        let take = Take { duration: 1.0, cut: Some([0.1, 0.6]), ..Default::default() };
        let mut previous = Vec::<PathBuf>::new();
        let mut seen = 0;
        let result = check_batches(&[(); 31], 2, |batch| {
            assert!(previous.iter().all(|file| !file.exists()));
            let inputs: Vec<_> = batch.iter().map(|_| CheckAudio::prepare(file.clone(), &take).unwrap()).collect();
            previous = inputs.iter().map(|input| input.path.clone()).collect();
            assert!(previous.iter().all(|file| file.is_file()));
            seen += inputs.len();
            if seen == 6 { return Err(crate::jobs::CANCELLED.to_string()); }
            Ok(())
        });
        assert_eq!(seen, 6);
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        assert!(previous.iter().all(|file| !file.exists()));
    }

    #[test]
    fn an_approval_between_attempts_stops_retries_and_batch_adoption() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        std::fs::create_dir_all(&p.models_root).unwrap();
        std::fs::write(p.models_root.join("active.json"), r#"{"asr_backend":"cpu","sep_backend":"cpu"}"#).unwrap();
        let mut project = sp::from_text("test", "One.", "Narrator");
        let b = &mut project.chapters[0].blocks[0];
        b.active = Some(1);
        b.takes.push(Take { n: 1, file: "original.wav".into(), ..Default::default() });
        let id = b.id.clone();
        let mut expected = BTreeMap::from([(id.clone(), b.clone())]);
        b.review = "approved".into();
        b.approved_take = Some(1);
        crate::speech::save(&p.workspace, "pid", &project).unwrap();
        assert!(voice_block(&p, "pid", &id, 1, "retry", None, None, &mut expected, &|_| {}).is_err());
        let made = BTreeMap::from([(id.clone(), vec![1])]);
        let outcome = check_run(&p, "pid", &made, false, true, &mut expected, &|_| {}).unwrap();
        assert_eq!(outcome.skipped, [id]);
        let saved = crate::speech::load(&p.workspace, "pid").unwrap();
        let block = &saved.chapters[0].blocks[0];
        assert_eq!((block.active, block.approved_take, block.review.as_str()), (Some(1), Some(1), "approved"));
        assert!(block.error.is_none());
    }

    #[test]
    fn a_late_check_does_not_override_a_take_selected_while_it_ran() {
        let mut block = Block { active: None, ..Default::default() };
        assert!(may_adopt_check_result(&block, None), "an unchanged choice may adopt the checked take");
        block.review = "approved".into();
        assert!(!may_adopt_check_result(&block, None));
        block.review.clear();
        block.active = Some(7);
        assert!(!may_adopt_check_result(&block, None), "a user selection made while QC ran wins over its late answer");
    }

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

    #[test]
    fn a_fragment_is_committed_only_on_the_text_and_take_it_was_cut_from() {
        let old = Take { n: 2, key: "k".into(), ..Default::default() };
        let mut block = Block { id: "b".into(), text: "Привет мир".into(), active: Some(2), takes: vec![old.clone()], ..Default::default() };
        assert!(fragment_on_same_take(&block, "k", "Привет мир", &old), "the same text, take and key");
        assert!(!fragment_on_same_take(&block, "other", "Привет мир", &old), "a voice, engine or param change shows in the key");
        block.text = "Пока мир".into();
        assert!(!fragment_on_same_take(&block, "k", "Привет мир", &old), "an edit of the text");
        block.text = "Привет мир".into();
        block.active = Some(3);
        assert!(!fragment_on_same_take(&block, "k", "Привет мир", &old), "another take made active");
    }

    #[test]
    fn a_repair_revoices_the_whole_block_when_the_active_take_key_is_stale() {
        let take = Take { key: "old-key".into(), ..Default::default() };
        assert!(!take_is_current_for_fix(&take, "current-key"));
        assert!(take_is_current_for_fix(&take, "old-key"));
    }

    #[test]
    fn a_concurrent_trim_change_is_refused_at_the_fragment_commit() {
        let old = Take { n: 2, key: "k".into(), cut: Some([0.5, 4.5]), ..Default::default() };
        let mut block = Block { id: "b".into(), text: "Привет мир".into(), active: Some(2), takes: vec![old.clone()], ..Default::default() };
        assert!(trim_unchanged(&block, &old), "the trim the fragment was fit for is the one the block keeps");
        block.takes[0].cut = Some([0.5, 5.0]);
        assert!(!trim_unchanged(&block, &old), "another window moved the edge: the fit no longer matches the kept part");
        block.takes[0].cut = None;
        assert!(!trim_unchanged(&block, &old), "a trim removed meanwhile is a change too");
    }

    #[test]
    fn a_failed_fragment_restores_its_text_and_take_only_if_still_current() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Book", "The cat.", "Narrator");
        let bid = project.chapters[0].blocks[0].id.clone();
        let block = &mut project.chapters[0].blocks[0];
        block.text = "The dog.".into();
        block.active = Some(2);
        block.takes = vec![
            Take { n: 1, file: format!("{bid}-1.flac"), key: "old".into(), ..Default::default() },
            Take { n: 2, file: format!("{bid}-2.flac"), key: "new".into(), text: "The dog.".into(), source: "fragment".into(), ..Default::default() },
        ];
        block.review.clear();
        block.approved_take = None;
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        rollback_fragment_candidate(&p, pid, &bid, 2, &Take { n: 1, file: format!("{bid}-1.flac"), key: "old".into(), ..Default::default() }, "new", "The dog.", "The cat.", &("approved".into(), Some(1), false)).unwrap();
        let restored = crate::speech::load(&p.workspace, pid).unwrap();
        let block = restored.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!((block.text.as_str(), block.active), ("The cat.", Some(1)));
        assert_eq!((block.review.as_str(), block.approved_take), ("approved", Some(1)));

        crate::speech::edit(&p.workspace, pid, |fresh| {
            let block = fresh.block_mut(&bid).unwrap();
            block.text = "The dog.".into();
            block.active = Some(2);
            block.review = "approved".into();
            block.approved_take = Some(2);
        }).unwrap();
        rollback_fragment_candidate(&p, pid, &bid, 2, &Take { n: 1, file: format!("{bid}-1.flac"), key: "old".into(), ..Default::default() }, "new", "The dog.", "The cat.", &("approved".into(), Some(1), false)).unwrap();
        let approval = crate::speech::load(&p.workspace, pid).unwrap();
        let block = approval.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!((block.text.as_str(), block.active, block.review.as_str(), block.approved_take), ("The dog.", Some(2), "approved", Some(2)), "rollback preserves an approval made during QC");

        crate::speech::edit(&p.workspace, pid, |fresh| {
            let block = fresh.block_mut(&bid).unwrap();
            block.text = "Concurrent edit.".into();
        }).unwrap();
        rollback_fragment_candidate(&p, pid, &bid, 2, &Take { n: 1, file: format!("{bid}-1.flac"), key: "old".into(), ..Default::default() }, "new", "The dog.", "The cat.", &("approved".into(), Some(1), false)).unwrap();
        let concurrent = crate::speech::load(&p.workspace, pid).unwrap();
        let block = concurrent.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!((block.text.as_str(), block.active), ("Concurrent edit.", Some(2)), "rollback leaves a later edit alone");
        assert_eq!((block.review.as_str(), block.approved_take), ("approved", Some(2)), "rollback leaves a later approval alone");
    }

    #[test]
    fn a_verdict_is_not_attached_to_a_take_the_window_changed() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.settings.lang = "ru".into();
        project.settings.auto_stress = false;
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let (checked_text, checked_key) = {
            let loaded = crate::speech::load(&p.workspace, pid).unwrap();
            let b = loaded.blocks().find(|b| b.id == bid).unwrap();
            (b.text.clone(), keys(&p, &loaded).remove(&bid).unwrap_or_default())
        };
        // a take the check ran on, and a healthy block to wrongly mark if the verdict were attached to the new choice
        crate::speech::edit(&p.workspace, pid, |fresh| {
            let b = fresh.block_mut(&bid).unwrap();
            b.takes.push(Take { n: 1, key: checked_key.clone(), ..Default::default() });
            b.active = Some(1);
        }).unwrap();
        // another window selects a different take while the check runs
        crate::speech::edit(&p.workspace, pid, |fresh| {
            let b = fresh.block_mut(&bid).unwrap();
            b.takes.push(Take { n: 2, key: checked_key.clone(), ..Default::default() });
            b.active = Some(2);
        }).unwrap();
        mark_checked_if_active(&p, pid, &[bid.clone()], &[bid.clone()], 1, &checked_text, &checked_key).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.active, Some(2), "the window's choice stays");
        assert!(block.error.is_none(), "the failed verdict of take 1 is not attached to take 2");
        // the same check still lands when the block really is the checked one
        crate::speech::edit(&p.workspace, pid, |fresh| { fresh.block_mut(&bid).unwrap().active = Some(1); }).unwrap();
        mark_checked_if_active(&p, pid, &[bid.clone()], &[bid.clone()], 1, &checked_text, &checked_key).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert!(block.error.is_some(), "the verdict lands on the take it was computed for");
    }

    #[test]
    fn a_verdict_for_another_script_is_not_attached_when_the_script_changed_back() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.settings.lang = "ru".into();
        project.settings.auto_stress = false;
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let checked_key = key_for_text(&p, &project, &project.chapters[0].blocks[0], "Новый текст.");
        crate::speech::edit(&p.workspace, pid, |fresh| {
            let b = fresh.block_mut(&bid).unwrap();
            b.takes.push(Take { n: 1, ..Default::default() });
            b.active = Some(1);
        }).unwrap();
        // the checker read the new script Y; the block was then restored to the original X before the verdict was finalised
        mark_checked_if_active(&p, pid, &[bid.clone()], &[bid.clone()], 1, "Новый текст.", &checked_key).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert_eq!(block.text, "Старый текст.", "the restored script stays");
        assert!(block.error.is_none(), "Y's verdict is not attached to the restored X");
        // when the block really reads Y, the verdict lands
        crate::speech::edit(&p.workspace, pid, |fresh| {
            fresh.block_mut(&bid).unwrap().text = "Новый текст.".into();
        }).unwrap();
        mark_checked_if_active(&p, pid, &[bid.clone()], &[bid.clone()], 1, "Новый текст.", &checked_key).unwrap();
        let project = crate::speech::load(&p.workspace, pid).unwrap();
        let block = project.blocks().find(|b| b.id == bid).unwrap();
        assert!(block.error.is_some(), "the verdict lands on the script it was computed for");
    }

    #[test]
    fn a_check_of_only_kept_recordings_needs_no_similarity_model() {
        let mut project = sp::from_text("Книга", "Текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        project.chapters[0].blocks[0].takes = vec![
            Take { n: 1, source: "own".into(), ..Default::default() },
            Take { n: 2, source: "own".into(), ..Default::default() },
        ];
        let made = BTreeMap::from([(bid.clone(), vec![1, 2])]);
        assert!(!needs_similarity(&project, &made, true), "recordings are their own reference: no similarity model");
        project.chapters[0].blocks[0].takes[1].source = "synth".into();
        assert!(needs_similarity(&project, &made, true), "a synthesized take needs the reference voice");
        assert!(!needs_similarity(&project, &made, false), "the setting off needs none whatever the take");
    }

    #[test]
    fn a_fragment_whose_block_changed_while_it_waited_for_the_worker_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let pid = "pid";
        let project = sp::from_text("Книга", "The cat sleeps.", "A");
        let bid = project.chapters[0].blocks[0].id.clone();
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let same = FragmentSource { text: "The cat sleeps.".into(), take: None };
        assert_ne!(revoice_range(&p, pid, &bid, 4, 7, "dog", Some(&same), &|_| {}).unwrap_err(), t!("speech-fragment-edited"), "the same block is not refused as edited");
        let moved = FragmentSource { text: "One cat sleeps.".into(), take: None };
        assert_eq!(revoice_range(&p, pid, &bid, 4, 7, "dog", Some(&moved), &|_| {}).unwrap_err(), t!("speech-fragment-edited"), "a text changed while the job waited");
        let other_take = FragmentSource { text: "The cat sleeps.".into(), take: Some(1) };
        assert_eq!(revoice_range(&p, pid, &bid, 4, 7, "dog", Some(&other_take), &|_| {}).unwrap_err(), t!("speech-fragment-edited"), "a take changed while the job waited");
    }

    #[test]
    fn a_phrase_is_prepared_with_the_reading_the_block_gives_it() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("Книга", "У нас 2 стола и 2 книги.", "Рассказчик");
        project.settings.lang = "ru".into();
        project.settings.auto_stress = false;
        let b = project.chapters[0].blocks[0].clone();
        let from = b.text.chars().enumerate().filter(|(_, c)| *c == '2').nth(1).map(|(i, _)| i).expect("the second 2");
        let new_text = take_fix::replace_chars(&b.text, from, from + 1, "2").expect("the chars are in the text");
        let phrase = prepared_in_context(&p, &project, &b, from, from + 1, &new_text).unwrap().spoken;
        assert_eq!(phrase.trim(), "две", "2 книги is две, not the два of 2 стола: {phrase}");
        let mut english = sp::from_text("Book", "The cat sleeps.", "A");
        english.settings.lang = "en".into();
        english.settings.normalize = false;
        let b = english.chapters[0].blocks[0].clone();
        assert_eq!(prepared_in_context(&p, &english, &b, 4, 7, "The dog sleeps.").unwrap().spoken, "dog", "the phrase reads as the block prepares it, prepared once");
        let mut replaced = sp::from_text("Book", "[rate:0.5]Hello", "Narrator");
        replaced.settings.lang = "en".into();
        replaced.settings.normalize = false;
        let b = replaced.chapters[0].blocks[0].clone();
        let fragment = prepared_in_context(&p, &replaced, &b, 0, b.text.chars().count(), "Bye").unwrap();
        assert_eq!(fragment.spoken, "Bye");
        assert!((crate::text::markup::rate_at(&fragment.original, fragment.at) - 1.0).abs() < 1e-9, "removed markup does not change the replacement's delivery");
        // changing the noun beside a number changes the number's reading, and the number's audio is outside the range
        let mut one_book = sp::from_text("Книга", "У нас 2 книги.", "Рассказчик");
        one_book.settings.lang = "ru".into();
        one_book.settings.auto_stress = false;
        let b = one_book.chapters[0].blocks[0].clone();
        let new_text = take_fix::replace_chars(&b.text, 8, 13, "стола").expect("the characters are in the text");
        assert_eq!(prepared_in_context(&p, &one_book, &b, 8, 13, &new_text).unwrap_err(), t!("speech-fragment-context"), "the retained number says две while the new noun reads два");
        // a boundary-spanning rule that stops matching leaves the retained audio saying what the corrected text no longer
        // does, even though preparing the corrected text changes nothing
        let mut ruled = sp::from_text("Book", "We visit New York today.", "Narrator");
        ruled.settings.lang = "en".into();
        ruled.dictionary.push(crate::text::pron_dict::Entry { id: "nyc".into(), find: "New York".into(), say: "NYC".into(), ..Default::default() });
        let b = ruled.chapters[0].blocks[0].clone();
        let new_text = take_fix::replace_chars(&b.text, 13, 17, "Jersey").expect("the characters are in the text");
        assert_eq!(prepared_in_context(&p, &ruled, &b, 13, 17, &new_text).unwrap_err(), t!("speech-fragment-context"), "the retained New was voiced as part of NYC");
        // an anchored rule matches the isolated phrase but not inside the block: the contextual phrase is passed as it is
        let mut anchored = sp::from_text("Book", "The kitty sleeps.", "Narrator");
        anchored.settings.lang = "en".into();
        anchored.dictionary.push(crate::text::pron_dict::Entry { id: "cat".into(), kind: "regex".into(), find: "^cat$".into(), say: "dog".into(), ..Default::default() });
        let b = anchored.chapters[0].blocks[0].clone();
        let new_text = take_fix::replace_chars(&b.text, 4, 9, "cat").expect("the characters are in the text");
        assert_eq!(prepared_in_context(&p, &anchored, &b, 4, 9, &new_text).unwrap().spoken, "cat", "the block reads cat, where the rule on the whole text does not match");
        // a rule that brings a rate control changes the delivery of the retained words after the replacement
        let mut rate_rule = sp::from_text("Book", "Say normal words.", "Narrator");
        rate_rule.settings.lang = "en".into();
        rate_rule.dictionary.push(crate::text::pron_dict::Entry { id: "slow".into(), find: "slow".into(), say: "[rate:0.5]slow".into(), ..Default::default() });
        let b = rate_rule.chapters[0].blocks[0].clone();
        let new_text = take_fix::replace_chars(&b.text, 4, 10, "slow").expect("the characters are in the text");
        assert_eq!(prepared_in_context(&p, &rate_rule, &b, 4, 10, &new_text).unwrap_err(), t!("speech-fragment-context"), "the rule would put the retained words under another rate");
        // a rule that reads the place slower is inherited by the phrase: it is voiced at the delivery the prepared block asks
        let mut slow_head = sp::from_text("Book", "The cat sleeps.", "Narrator");
        slow_head.settings.lang = "en".into();
        slow_head.dictionary.push(crate::text::pron_dict::Entry { id: "the".into(), find: "the".into(), say: "[rate:0.5]the".into(), ..Default::default() });
        let b = slow_head.chapters[0].blocks[0].clone();
        let new_text = take_fix::replace_chars(&b.text, 4, 7, "dog").expect("the characters are in the text");
        let phrase = prepared_in_context(&p, &slow_head, &b, 4, 7, &new_text).unwrap();
        assert_eq!(phrase.spoken, "dog");
        assert!((crate::text::markup::rate_at(&phrase.original, phrase.at) - 0.5).abs() < 1e-9, "the phrase inherits the delivery the prepared block gives the place");
    }

    #[test]
    fn the_voice_a_phrase_is_prepared_for_is_the_one_the_block_is_voiced_with() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("Book", "The cat sleeps.", "Narrator");
        project.chapters[0].blocks[0].voice = Some("Anna".into());
        let b = project.chapters[0].blocks[0].clone();
        assert_eq!(effective_voice(&p, &project, &b).unwrap(), Some("Anna".to_string()), "a local block is prepared for its own voice");
    }

    #[test]
    fn a_guard_flaw_keeps_the_take_the_block_sounds_with_from_passing() {
        let clean = crate::audio::qc::Check { passed: true, text_checked: true, ..Default::default() };
        let mut block = Block { id: "b".into(), active: Some(1), takes: vec![Take { n: 1, qc: Some(clean.clone()), ..Default::default() }], ..Default::default() };
        assert!(stayed_passed(&block), "a clean saved check passes");
        block.takes[0].qc = marked(Some(clean), &["clipped".to_string()]);
        assert!(!stayed_passed(&block), "the guard's clipped defect is saved in the check and fails it");
        block.active = None;
        assert!(!stayed_passed(&block), "no take, nothing passed");
    }

    #[test]
    fn a_corrected_text_carries_the_key_the_committed_text_gets() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        project.settings.lang = "ru".into();
        project.settings.auto_stress = false;
        let b = project.chapters[0].blocks[0].clone();
        assert_eq!(key_for_text(&p, &project, &b, &b.text), keys(&p, &project)[&b.id], "an unchanged text has its unchanged key");
        let ahead = key_for_text(&p, &project, &b, "Новый текст.");
        project.chapters[0].blocks[0].text = "Новый текст.".into();
        assert_eq!(ahead, keys(&p, &project)[&b.id], "the key taken for the phrase before the project holds it is the one it gets");
    }

    #[test]
    fn a_cue_is_fitted_over_the_part_of_a_trimmed_take_the_project_keeps() {
        let mut project = SpeechProject::default();
        project.settings.timeline = true;
        project.settings.max_stretch = 1.2;
        project.settings.lead_into_silence = false;
        let block = Block { id: "a".into(), speaker: "A".into(), text: "Текст.".into(), start: Some(0.0), end: Some(1.0), ..Default::default() };
        let next = Block { id: "b".into(), speaker: "A".into(), text: "Дальше.".into(), start: Some(1.5), end: Some(2.5), ..Default::default() };
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block.clone(), next] }];
        let samples = vec![0.0f32; 4 * SR as usize];
        // four seconds of audio do not fit the 1.5 s slot, but the one second the trim keeps does
        let kept = fit_to_cue_clip(&project, &block, samples, 1.0, 1.0).unwrap();
        assert_eq!(kept.stretch, 1.0, "the kept interval has room");
        assert!(!kept.over);
        assert!(kept.needed < 1.0, "the fit was measured over the kept one second, not the whole file: {}", kept.needed);
        // an already accelerated take may take no further speed inside the configured cap
        let long = vec![0.0f32; (1.8 * SR as f64) as usize];
        let more = fit_to_cue_clip(&project, &block, long, 1.8, 1.25).unwrap();
        assert_eq!(more.stretch, 1.0, "1.25 of the 1.2 cap is spent already");
        assert!(more.over, "the cue cannot take another unit without passing the cap");
    }

    #[test]
    fn a_requested_edge_pause_survives_the_fragment_trim() {
        assert_eq!(edge_pauses("[pause 500] Hello. [pause 300]"), (0.5, 0.3));
        assert_eq!(edge_pauses("Hello."), (0.0, 0.0));
        let sr = 24_000;
        let speech = vec![0.5f32; sr as usize];
        let tail = keep_edge_pauses(speech.clone(), 0.0, 0.3, sr);
        assert_eq!(tail.len(), speech.len() + ((0.3 - 0.060) * sr as f64).round() as usize, "the asked pause is put back after the trim's margin");
        let lead = keep_edge_pauses(speech.clone(), 0.5, 0.0, sr);
        assert_eq!(lead.len(), speech.len() + ((0.5 - 0.060) * sr as f64).round() as usize, "the asked pause before the words is put back");
    }

    #[test]
    fn a_replacement_must_leave_the_markup_state_after_it_as_it_found_it() {
        assert_eq!(outgoing("The cat sleeps.", 7), outgoing("The dog sleeps.", 7), "same tempo and delivery after the words");
        assert_ne!(outgoing("The cat sleeps.", 7), outgoing("The dog [rate:0.5] sleeps.", 18), "a rate tag in the phrase changes the rest");
        assert_ne!(outgoing("Hi. The cat sleeps.", 11), outgoing("Hi. The cat <|style:whispering|> sleeps.", 32), "a sentence tag in the phrase changes the rest");
        // words after the range must keep their state; with no word after it a whole-block replacement may change it
        assert!(outgoing_kept("The cat sleeps.", 4, 7, "The dog sleeps.", "dog"));
        assert!(!outgoing_kept("The cat sleeps.", 4, 7, "The dog [rate:0.5] sleeps.", "dog [rate:0.5]"));
        assert!(outgoing_kept("[rate:0.5]Hello", 0, "[rate:0.5]Hello".chars().count(), "Bye", "Bye"), "nothing follows the whole selection");
        assert_eq!(first_spoken_char("[rate:1]sleeps."), Some(8), "markup characters do not count as the first spoken character");
        assert_eq!(first_spoken_char(" < 5"), Some(3), "an unmatched comparison sign is literal text");
        assert_eq!(first_spoken_char("[rate:1 value"), Some(1), "an unmatched bracket is literal text");
        assert!(outgoing_kept("The cat [rate:1]sleeps.", 4, 7, "The [rate:0.5]dog [rate:1]sleeps.", "[rate:0.5]dog"), "a retained suffix control takes effect before its first spoken word");
    }

    #[test]
    fn a_neighbor_timing_change_invalidates_a_fragment_fit_snapshot() {
        let mut project = sp::from_text("Book", "First.\nSecond.", "Narrator");
        project.settings.timeline = true;
        project.chapters[0].blocks.push(Block { id: "second".into(), speaker: "Narrator".into(), text: "Second.".into(), ..Default::default() });
        let blocks = &mut project.chapters[0].blocks;
        blocks[0].start = Some(0.0);
        blocks[0].end = Some(2.0);
        blocks[1].start = Some(3.0);
        blocks[1].end = Some(5.0);
        let target = blocks[0].clone();
        let before = cue_boundary_snapshot(&project, &target);
        project.chapters[0].blocks[1].start = Some(2.5);
        assert_ne!(before, cue_boundary_snapshot(&project, &target));
        let target = project.chapters[0].blocks[1].clone();
        let before = cue_boundary_snapshot(&project, &target);
        project.chapters[0].blocks[0].end = Some(2.5);
        assert_ne!(before, cue_boundary_snapshot(&project, &target));
    }

    #[test]
    fn a_whole_take_replacement_carries_its_own_synthesis() {
        let mut take = Take { n: 2, seed: 1, temperature: 0.1, top_k: 3, top_p: 0.2, max_tokens: 4, synth_secs: 5.0, retried: vec!["old".into()], first_ms: Some(7), heard_ms: Some(8), ..Default::default() };
        let voiced = Take { seed: 11, temperature: 0.7, top_k: 30, top_p: 0.9, max_tokens: 64, synth_secs: 1.5, retried: vec!["fit".into()], first_ms: Some(70), heard_ms: Some(80), ..Default::default() };
        fresh_synthesis(&mut take, &voiced);
        assert_eq!((take.seed, take.temperature, take.top_k, take.top_p, take.max_tokens, take.synth_secs), (11, 0.7, 30, 0.9, 64, 1.5));
        assert_eq!(take.retried, vec!["fit".to_string()]);
        assert_eq!((take.first_ms, take.heard_ms), (Some(70), Some(80)));
        assert_eq!(take.native_speed, 1.0, "the native tempo is the one the fresh synthesis wrote at");
    }

    #[test]
    fn a_take_of_an_old_project_has_a_normal_native_speed() {
        let take: Take = serde_json::from_str("{\"n\": 1, \"fit_stretch\": 1.1}").expect("an old take");
        assert_eq!(take.native_speed, 1.0, "a take written before the field was recorded has no engine tempo to keep");
    }

    #[test]
    fn a_fragment_take_keeps_the_flaws_of_the_audio_it_carries() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("Книга", "Старый текст.", "Рассказчик");
        let bid = project.chapters[0].blocks[0].id.clone();
        let old = Take { n: 1, file: "x.flac".into(), key: "k".into(), flawed: vec!["hum".into()], ..Default::default() };
        let block = &mut project.chapters[0].blocks[0];
        block.takes.push(old.clone());
        block.active = Some(1);
        let n = add_take(&mut project, &p, "pid", &bid, &old, &vec![0.0f32; 240], 24_000, "key".into(), "fragment", "Новый текст.".into(), Some(&["clipped".to_string()]), true).unwrap();
        let take = project.blocks().find(|b| b.id == bid).unwrap().takes.iter().find(|t| t.n == n).unwrap();
        assert_eq!(take.flawed, vec!["hum".to_string(), "clipped".to_string()], "the retained audio keeps its cause and the phrase adds its own");
        let again = add_take(&mut project, &p, "pid", &bid, &old, &vec![0.0f32; 240], 24_000, "key".into(), "patch", "Старый текст.".into(), None, true).unwrap();
        let take = project.blocks().find(|b| b.id == bid).unwrap().takes.iter().find(|t| t.n == again).unwrap();
        assert_eq!(take.flawed, vec!["hum".to_string()], "a patch has no new cause and keeps the old take's");
        let whole = add_take(&mut project, &p, "pid", &bid, &old, &vec![0.0f32; 240], 24_000, "key".into(), "fragment", "Новый текст.".into(), Some(&["clipped".to_string()]), false).unwrap();
        let take = project.blocks().find(|b| b.id == bid).unwrap().takes.iter().find(|t| t.n == whole).unwrap();
        assert_eq!(take.flawed, vec!["clipped".to_string()], "the whole old take is gone, so only the phrase's cause stays");
    }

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
    fn export_names_are_unique_on_case_insensitive_filesystems() {
        let mut used = std::collections::HashSet::new();
        assert_eq!(unique_export_name("Book - Chapter.mp3", &mut used), "Book - Chapter.mp3");
        assert_eq!(unique_export_name("book - chapter.MP3", &mut used), "book - chapter (2).MP3");
        assert_eq!(unique_export_name("Book - Chapter.mp3", &mut used), "Book - Chapter (3).mp3");
    }

    #[test]
    fn inserted_silence_is_measured_from_the_prepared_text_and_fitted_duration() {
        let (prepared, _) = crate::text::ssml::to_markup(r#"<speak>Hi.<break time="3s"/>There.</speak>"#);
        let (total, inner) = inserted_pauses_after_fit(&prepared, 1.25);
        assert!((total - 2.4).abs() < 1e-9, "prepared SSML pause scaled by fitting: {total}");
        assert!((inner - 2.4).abs() < 1e-9, "the between phrase pause scaled by fitting: {inner}");
    }

    #[test]
    fn a_revoiced_sentence_records_its_fitted_pause_not_the_unstretched_request() {
        let fitted = Take { inserted_silence: Some(2.4), inserted_silence_inner: Some(2.4), ..Default::default() };
        assert_eq!(revived_pause_record(&fitted, 0.0), (2.4, 2.4));
        assert_eq!(revived_pause_record(&fitted, 3.0), (5.4, 2.4), "the block's trailing pause is restored as explicitly appended");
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

    #[test]
    fn a_ready_chapter_exports_while_another_chapter_is_pending() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_files_split("Book", &[("Prologue.txt".into(), "Hello.".into()), ("Chapter one.txt".into(), "Good morning.".into())], "Narrator", "paragraphs");
        project.settings.loudness = "acx".into();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        let file = "take.wav";
        let duration = 8;
        let samples: Vec<_> = (0..duration * SR).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect();
        crate::audio::wavio::write_mono_f32(&dir.join(file), &samples, SR).unwrap();
        let block = &mut project.chapters[0].blocks[0];
        block.takes.push(Take { n: 1, file: file.into(), key: keys[&block.id].clone(), duration: f64::from(duration), ..Default::default() });
        block.active = Some(1);
        crate::speech::save(&p.workspace, "pid", &project).unwrap();
        let options = ExportOpts {
            format: "mp3".into(), chapter: Some(project.chapters[0].id.clone()), per_block: false,
            part_minutes: None, per_chapter: false, stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default(),
        };
        let exported = export(&p, "pid", &options, &|_| {}).unwrap();
        assert_eq!(exported["skipped"], 0);
        let timings = p.workspace.join("pid/exports").join(exported["timings"].as_str().unwrap());
        let timeline: Value = serde_json::from_slice(&std::fs::read(timings).unwrap()).unwrap();
        assert_eq!(exported["marks"][0]["start"], 0.8);
        assert_eq!(exported["marks"][0]["start"], timeline["blocks"][0]["start"]);
        assert_eq!(exported["marks"][0]["end"], timeline["blocks"][0]["end"]);
        let output = p.workspace.join("pid/exports").join(exported["file"].as_str().unwrap());
        let decoded = root.path().join("decoded.wav");
        crate::audio::media::extract_audio(&output, &decoded, 44_100, 2).unwrap();
        let (channel, rate) = crate::audio::wavio::read_mono_f32(&decoded).unwrap();
        let measured = crate::audio::loudness::integrated_lufs(&channel, rate).unwrap() + crate::audio::loudness::DUAL_MONO_DB;
        assert!((measured + 20.0).abs() < 0.6, "exported loudness: {measured} LUFS");
        assert_eq!(export_check(&p, "pid", &project)[0]["block"], project.chapters[1].blocks[0].id);
    }

    #[test]
    fn acx_chapters_are_independent_and_have_unique_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_files_split("Book", &[("A.txt".into(), "First.".into()), ("B.txt".into(), "Second.".into()), ("C.txt".into(), "Third.".into())], "N", "paragraphs");
        project.settings.loudness = "acx".into();
        project.settings.export_name = "{chapter}".into();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        for (i, chapter) in project.chapters.iter_mut().enumerate() {
            chapter.title = ["Intro.part", "Intro", "Intro"][i].into();
            let file = format!("{i}.wav");
            let amplitude = [0.2, 0.015, 0.1][i];
            let samples: Vec<_> = (0..8 * SR).map(|n| amplitude * (n as f32 * 0.05).sin()).collect();
            crate::audio::wavio::write_mono_f32(&dir.join(&file), &samples, SR).unwrap();
            let b = &mut chapter.blocks[0];
            b.takes.push(Take { n: 1, file, key: keys[&b.id].clone(), duration: 8.0, ..Default::default() });
            b.active = Some(1);
        }
        crate::speech::save(&p.workspace, "pid", &project).unwrap();
        let opts = ExportOpts { format: "mp3".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: true, stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default() };
        let result = export(&p, "pid", &opts, &|_| {}).unwrap();
        let parts = result["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        let exports = p.workspace.join("pid/exports");
        let decode = |part: &Value| {
            let wav = root.path().join("decoded.wav");
            crate::audio::media::extract_audio(&exports.join(part["file"].as_str().unwrap()), &wav, 44_100, 2).unwrap();
            crate::audio::wavio::read_mono_f32(&wav).unwrap().0
        };
        for (i, part) in parts.iter().enumerate() {
            let stem = ["Intro.part", "Intro", "Intro (2)"][i];
            assert_eq!(part["file"], format!("{stem}.mp3"));
            assert_eq!(part["timings"], format!("{stem}.timings.json"));
            let read = |key: &str| -> Value {
                serde_json::from_slice(&std::fs::read(exports.join(part[key].as_str().unwrap())).unwrap()).unwrap()
            };
            assert_eq!(read("recipe")["blocks"][0]["start"], 0.8);
            assert_eq!(read("timings")["blocks"][0]["start"], 0.8);
            assert_eq!(part["marks"][0]["start"], 0.8);
            assert!(std::fs::read_to_string(exports.join(format!("{stem}.srt"))).unwrap().contains("00:00:00,800"));
            let combined = decode(part);
            let single_opts = ExportOpts { format: "mp3".into(), chapter: Some(project.chapters[i].id.clone()), per_block: false, part_minutes: None, per_chapter: true, stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default() };
            let single = export(&p, "pid", &single_opts, &|_| {}).unwrap();
            assert_eq!(single["acx"], part["acx"]);
            assert_eq!(single["marks"], part["marks"]);
            assert!(combined == decode(&single));
        }
    }

    #[test]
    fn a_single_chapter_export_uses_its_title_in_the_filename() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.chapters[0].title = "Introduction".into();
        project.settings.loudness = "acx".into();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        let file = "take.wav";
        let samples: Vec<_> = (0..8 * SR).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect();
        crate::audio::wavio::write_mono_f32(&dir.join(file), &samples, SR).unwrap();
        let block = &mut project.chapters[0].blocks[0];
        block.takes.push(Take { n: 1, file: file.into(), key: keys[&block.id].clone(), duration: 8.0, ..Default::default() });
        block.active = Some(1);
        crate::speech::save(&p.workspace, "pid", &project).unwrap();

        let options = ExportOpts { format: "mp3".into(), chapter: None, per_block: false, part_minutes: None, per_chapter: true, stems: false, allow_duration: false, allow_unvoiced: false, quality: Default::default() };
        let exported = export(&p, "pid", &options, &|_| {}).unwrap();
        assert_eq!(exported["file"], "01 Book - Introduction.mp3");

        let chapter = project.chapters[0].id.clone();
        project.chapters.insert(0, sp::Chapter { id: "preface".into(), title: "Preface".into(), blocks: Vec::new() });
        crate::speech::save(&p.workspace, "pid", &project).unwrap();
        let selected = ExportOpts { chapter: Some(chapter), ..options };
        let exported = export(&p, "pid", &selected, &|_| {}).unwrap();
        assert_eq!(exported["file"], "02 Book - Introduction.mp3");
    }

    #[test]
    fn a_reverted_take_leaves_a_healthy_take_unmarked() {
        let id = "b";
        let healthy = crate::audio::qc::Check { passed: true, ..Default::default() };
        let bad = crate::audio::qc::Check { passed: false, ..Default::default() };
        let failed = vec![id.to_string()];
        assert_eq!(still_failed(Some(2), 2, &failed, id, &healthy), failed, "the new take stayed: its failures are the block's");
        assert!(!kept_passed(Some(2), 2, &failed, &healthy));
        assert!(still_failed(Some(1), 2, &failed, id, &healthy).is_empty(), "the healthy old take stayed: nothing to mark");
        assert!(kept_passed(Some(1), 2, &failed, &healthy));
        assert_eq!(still_failed(Some(1), 2, &failed, id, &bad), failed, "the old take stayed and it failed");
        assert!(!kept_passed(Some(1), 2, &failed, &bad));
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

    /// A block's own uploaded reference is a voice for an engine that speaks only by reference: the readiness check must
    /// not stop the Audio8 synthesis `synth_block_with` can do, while a reference-free block is still named.
    #[test]
    fn a_block_local_reference_is_a_voice_the_readiness_check_accepts() {
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        let mut project = sp::from_text("Книга", "Первая фраза.", "n");
        project.settings.engine = crate::engines::audio8::ENGINE.into();
        let all = wanted(&project, &Scope::default());
        assert!(no_voice(&p, &project, &all).is_some(), "Audio8 with no reference and no library voice cannot speak");
        project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: "ref.wav".into(), text: "Первая фраза.".into(), whole: true });
        assert_eq!(no_voice(&p, &project, &all), None, "the block's own reference is the cloning input");
        project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef::default());
        assert!(no_voice(&p, &project, &all).is_some(), "an empty reference is no voice");
        assert!(lint(&p, &project).iter().any(|i| i["kind"] == "no_voice"), "and the same block is told it before voicing");
    }

    /// Drama 3 and the Russian-stress Qwen clone used to stop a block with no library voice before looking at its own
    /// reference, while the readiness check had just called it ready: both must accept the reference the same way.
    #[test]
    fn an_own_reference_is_a_voice_for_the_engines_that_speak_by_reference() {
        let drama = crate::engines::models::DRAMA_TTS;
        let stressed = crate::engines::qwen_tts::ENGINE_STRESS;
        for engine in [drama, stressed] {
            assert!(lacks_a_voice(engine, None, false), "{engine}: no voice and no reference cannot speak");
            assert!(!lacks_a_voice(engine, None, true), "{engine}: its own reference is the voice");
            assert!(!lacks_a_voice(engine, Some("Vera"), false), "{engine}: a library voice is the reference");
        }
        let work = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: work.path().into(), workspace: work.path().join("ws"), voices_dir: work.path().join("voices"), models_root: work.path().join("models") };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        for engine in [drama, stressed, crate::engines::audio8::ENGINE] {
            let mut project = sp::from_text("Книга", "Первая фраза.", "n");
            project.settings.engine = engine.into();
            let all = wanted(&project, &Scope::default());
            project.chapters[0].blocks[0].own_ref = Some(sp::OwnRef { file: "ref.wav".into(), text: "Первая фраза.".into(), whole: false });
            assert_eq!(no_voice(&p, &project, &all), None, "{engine}: the readiness check takes the block's own reference");
            assert!(!lint(&p, &project).iter().any(|i| i["kind"] == "no_voice"), "{engine}: nor does the lint");
            assert!(!lacks_a_voice(engine, None, true), "{engine}: the synthesis guard takes it too");
        }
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
        assert_eq!(sp::status(&project, &pauses, "k"), "skipped");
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
        assert_eq!(sp::status(&after, b, &keys(&p, &after)["a"]), "ready", "the take made with the old name is still the block's voice");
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

    #[test]
    fn indexed_continuations_match_individual_keys_across_chapters_and_filtered_listings() {
        let root = tempfile::tempdir().unwrap();
        let paths = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = SpeechProject::default();
        project.settings.continuation = true;
        project.settings.lang = "en".into();
        project.settings.engine = "higgs".into();
        project.cast.insert("A".into(), "one".into());
        project.cast.insert("B".into(), "two".into());
        let mut blocks = Vec::new();
        for n in 0..10 {
            let mut block = Block { id: format!("b{n}"), speaker: "A".into(), text: "Some words.".into(), ..Default::default() };
            if n == 1 { block.speaker = "B".into(); }
            if n == 2 { block.hidden = true; }
            if n == 5 { block.voice = Some("two".into()); }
            if n == 0 { block.review = "approved".into(); }
            if n != 6 {
                let voice = if n == 4 { "wrong".into() } else { project.voice_of(&block).unwrap() };
                let spoken = if n == 3 { " " } else { "Some words." };
                block.takes.push(Take { n: 1, file: format!("{n}.flac"), voice, spoken: spoken.into(), ..Default::default() });
                block.active = Some(1);
            }
            blocks.push(block);
        }
        let rest = blocks.split_off(5);
        project.chapters = vec![
            sp::Chapter { id: "a".into(), title: String::new(), blocks },
            sp::Chapter { id: "b".into(), title: String::new(), blocks: rest },
        ];
        let index = sp::continuation_index(&project);
        assert_eq!(index["b5"].0.id, "b1");
        assert_eq!(index["b7"].0.id, "b0");
        let all = keys_cached(&paths, &project);
        let listing = keys_for_listing(&paths, &project, &[]);
        for b in project.blocks() {
            assert_eq!(index.get(b.id.as_str()).copied(), sp::continuation_source(&project, b));
            assert_eq!(block_key(&paths, &project, b).unwrap(), all[&b.id]);
            if let Some(key) = listing.get(&b.id) {
                assert_eq!(*key, all[&b.id]);
            }
        }
        assert!(!listing.contains_key("b0"));
        assert!(listing.contains_key("b7"));
        project.chapters[0].blocks[0].takes[0].file = "replaced.flac".into();
        let after = keys_cached(&paths, &project);
        assert_ne!(after["b7"], all["b7"]);
        let b = project.blocks().find(|b| b.id == "b7").unwrap();
        assert!(!render_current(&paths, &project, b, &all["b7"]).unwrap());
        assert_eq!(after["b5"], all["b5"]);
    }

    #[test]
    fn a_higgs_render_cannot_load_a_model_different_from_its_key() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Hello.", "Narrator");
        project.settings.engine = "higgs".into();
        let block = &project.chapters[0].blocks[0];
        let compiled = pron_dict::compiled(&[]);
        let models = RenderModels::capture(&p, &["higgs"]);
        let selected = models.higgs.as_deref().unwrap();
        let key = block_key_at(&p, &project, block, &compiled, Some(&models));
        let custom = root.path().join("custom");
        std::fs::create_dir(&custom).unwrap();
        for name in ["config.json", "tokenizer.json", "changed.gguf"] {
            std::fs::write(custom.join(name), b"{}").unwrap();
        }
        crate::engines::models::set_selection(&p.models_root, "higgs_model", custom.to_str().unwrap()).unwrap();
        assert_eq!(key, block_key_at(&p, &project, block, &compiled, Some(&models)));
        assert_ne!(key, block_key_with(&p, &project, block, &compiled));
        let error = tts_host::higgs_at(&p.repo_root, &p.models_root, Some(selected)).err().unwrap();
        assert_eq!(error, t!("speech-fragment-edited"));
        crate::engines::models::set_selection(&p.models_root, "higgs_model", "none").unwrap();
        assert_eq!(key, block_key_with(&p, &project, block, &compiled));
    }

    #[test]
    fn comparison_failure_never_leaves_one_side_or_overwrites_existing_audio() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().join("published");
        std::fs::create_dir(&dir).unwrap();
        let takes = ["left.flac", "right.flac"].map(|file| Take { file: file.into(), ..Default::default() });
        for conflict in [true, false] {
            for take in &takes { std::fs::write(work.path().join(&take.file), "new").unwrap(); }
            if conflict { std::fs::write(dir.join("right.flac"), "old").unwrap(); }
            let result = publish_comparison(work.path(), &dir, &takes, || {
                assert!(!conflict);
                Err("save failed".into())
            });
            assert!(result.is_err());
            assert!(!dir.join("left.flac").exists());
            if conflict {
                assert_eq!(std::fs::read(dir.join("right.flac")).unwrap(), b"old");
                std::fs::remove_file(dir.join("right.flac")).unwrap();
            } else {
                assert!(!dir.join("right.flac").exists());
            }
        }
        let block = Block { takes: vec![Take { n: u32::MAX, ..Default::default() }], ..Default::default() };
        assert!(next_take_number(&block).is_err());
    }

    #[test]
    fn qwen_and_voxcpm_cannot_synthesize_with_a_model_different_from_their_key() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let qwen = crate::engines::qwen_tts::ENGINE;
        let vox = crate::engines::voxcpm::ENGINE;
        let compiled = pron_dict::compiled(&[]);
        let models = RenderModels::capture(&p, &[qwen, vox]);
        let mut project = sp::from_text("t", "Hello.", "Narrator");
        let adapter = root.path().join("adapter");
        std::fs::create_dir(&adapter).unwrap();
        for file in ["lora_weights.safetensors", "lora_config.json"] {
            std::fs::write(adapter.join(file), b"{}").unwrap();
        }
        crate::engines::models::set_selection(&p.models_root, "qwen_tts_quant", "Q8_0").unwrap();
        crate::engines::models::set_selection(&p.models_root, "voxcpm_lora", adapter.to_str().unwrap()).unwrap();
        for engine in [qwen, vox] {
            project.settings.engine = engine.to_string();
            let block = &project.chapters[0].blocks[0];
            assert_ne!(block_key_at(&p, &project, block, &compiled, Some(&models)), block_key_with(&p, &project, block, &compiled));
        }
        let qwen_error = tts_host::qwen_at(&p.models_root, true, false, models.qwen.as_deref()).err().unwrap();
        assert_eq!(qwen_error, t!("speech-fragment-edited"));
        let vox_error = tts_host::voxcpm_at(&p.repo_root, &p.models_root, models.vox.as_deref()).err().unwrap();
        assert_eq!(vox_error, t!("speech-fragment-edited"));
    }

    #[test]
    fn voxcpm_blocks_use_voxcpm_identity_and_report_its_missing_model() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        crate::engines::models::set_selection(&p.models_root, "tts_backend", "cpu").unwrap();
        let mut project = sp::from_text("t", "Hello.", "Narrator");
        project.settings.engine = crate::engines::voxcpm::ENGINE.into();
        let block = &project.chapters[0].blocks[0];
        let compiled = pron_dict::compiled(&[]);
        assert_eq!(engine_tag(&p, &project, project.engine_of(block)), "voxcpm2:q8_0:none");
        let error = synth_block_input(&p, "pid", &project, block, 1, &compiled, None, None, None).err().unwrap();
        assert_eq!(error, t!("render-voxcpm-missing"));
    }

    #[test]
    fn google_plans_only_rendered_takes_with_a_valid_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Hello.", "Narrator");
        project.settings.engine = "google".into();
        project.settings.cloud_voice = "Kore".into();
        let id = project.chapters[0].blocks[0].id.clone();
        let ids = HashSet::from([&id]);
        let plan = |project: &SpeechProject, scope: &Scope| google_phrases(&p, project, &ids, scope, 2, "Kore");
        let scope = Scope { force: true, ..Default::default() };
        let block = &project.chapters[0].blocks[0];
        let plain = block_key(&p, &project, block).unwrap();
        let path = pron_dict::global_path(root.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{").unwrap();
        assert!(plan(&project, &scope).err().unwrap().contains("pronunciation.json"));
        let entry = pron_dict::Entry { id: "e".into(), find: "Hello".into(), say: "Greetings".into(), voice: "Kore".into(), ..Default::default() };
        pron_dict::save_global(root.path(), &[entry]).unwrap();
        let phrases = plan(&project, &scope).unwrap();
        assert_eq!(phrases.iter().map(|w| (w.text.as_str(), w.n)).collect::<Vec<_>>(), [("Greetings.", 1), ("Greetings.", 2)]);
        assert_eq!(engine_text_of(&p, &project, block, &block.text).unwrap(), "Greetings.");
        assert!(!render_current(&p, &project, block, &plain).unwrap());
        let changed = block_key(&p, &project, block).unwrap();
        assert_eq!(keys_cached(&p, &project)[&id], changed);
        assert_eq!(key_for_text(&p, &project, block, &block.text), changed);
        let block = &mut project.chapters[0].blocks[0];
        block.takes.push(Take { n: 1, ..Default::default() });
        block.active = Some(1);
        block.review = "approved".into();
        assert!(plan(&project, &scope).unwrap().is_empty());
        let explicit = Scope { ids: Some(vec![id.clone()]), ..scope };
        assert_eq!(plan(&project, &explicit).unwrap().iter().map(|w| w.n).collect::<Vec<_>>(), [2, 3]);
        project.dictionary.push(pron_dict::Entry::default());
        assert!(plan(&project, &explicit).is_err());
    }

    #[test]
    fn inherited_render_parameters_invalidate_all_key_paths() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "Hello.", "Narrator");
        let b = project.chapters[0].blocks[0].clone();
        let key = |project: &SpeechProject| {
            let key = block_key(&p, project, &b).unwrap();
            assert_eq!(key, keys_cached(&p, project)[&b.id]);
            assert_eq!(key, keys(&p, project)[&b.id]);
            assert_eq!(key, key_for_text(&p, project, &b, &b.text));
            key
        };
        let base = key(&project);
        project.settings.params.seed += 1;
        assert_eq!(key(&project), base, "a random seed ignores the saved value");
        project.settings.params.max_tokens = 256;
        assert!(!render_current(&p, &project, &b, &base).unwrap());
        let limited = key(&project);
        project.settings.params.seed_mode = "inc".into();
        let inc = key(&project);
        project.settings.params.seed += 1;
        let shifted = key(&project);
        project.settings.params.seed_mode = "dec".into();
        let dec = key(&project);
        project.settings.params.top_p -= 0.0001;
        assert_eq!(HashSet::from([base, limited, inc, shifted, dec, key(&project)]).len(), 6);
        project.settings.engine = crate::engines::supertonic::ENGINE.into();
        let voice = key(&project);
        let mut cast = project.settings.params.clone();
        cast.speed += 0.05;
        project.cast_params.insert(b.speaker.clone(), cast);
        assert!(!render_current(&p, &project, &b, &voice).unwrap());
        let faster = key(&project);
        project.cast_params.get_mut(&b.speaker).unwrap().steps += 1;
        assert_ne!(key(&project), faster);
        project.settings.one_voice = true;
        assert_eq!(key(&project), voice);
    }

    #[test]
    fn render_snapshot_rejects_changes_to_the_block_or_its_inputs() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("t", "First paragraph.\n\nSecond paragraph.", "Narrator");
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        let voice = p.voices_dir.join("Speaker.wav");
        std::fs::write(&voice, b"audio").unwrap();
        project.settings.voice = Some("Speaker".into());
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let touch = |ms| std::fs::File::options().write(true).open(&voice).unwrap()
            .set_modified(stamp + std::time::Duration::from_millis(ms)).unwrap();
        touch(0);
        let source = project.chapters[0].blocks[0].clone();
        let key = block_key(&p, &project, &source).unwrap();
        touch(10);
        assert!(!render_current(&p, &project, &source, &key).unwrap());
        touch(0);
        project.chapters[0].blocks[1].text.push('!');
        assert!(render_current(&p, &project, &source, &key).unwrap());
        project.chapters[0].blocks[0].review = "approved".into();
        assert!(!render_current(&p, &project, &source, &key).unwrap());
        project.chapters[0].blocks[0] = source.clone();
        project.settings.params.temperature += 0.1;
        assert!(!render_current(&p, &project, &source, &key).unwrap());
        project.chapters.clear();
        assert!(!render_current(&p, &project, &source, &key).unwrap());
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
    fn legacy_voice_timestamp_matches_only_the_original_synthesis_inputs() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        let audio = p.voices_dir.join("Anna.wav");
        let transcript = p.voices_dir.join("Anna.txt");
        std::fs::write(&audio, b"wav").unwrap();
        std::fs::write(&transcript, "Reference").unwrap();
        let set_time = |ms| std::fs::File::options().write(true).open(&audio).unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms))).unwrap();
        set_time(1_700_000_000_280);
        let mut project = sp::from_text("Poem", "Hello.", "Narrator");
        project.settings.lang = "en".into();
        project.settings.auto_stress = false;
        project.settings.engine = "drama3".into();
        project.settings.voice = Some("Anna".into());
        let id = project.chapters[0].blocks[0].id.clone();
        let old_tag = format!("Anna|3|1700000000|{}", blake3::hash(b"Reference").to_hex());
        let old = keys_with_voice_tag(&p, &project, |_, _| VoiceTags::exact(old_tag.clone()))[&id].clone();
        let precise = keys(&p, &project)[&id].clone();
        assert_ne!(precise, old);
        let block = &mut project.chapters[0].blocks[0];
        block.takes.push(Take { n: 1, key: old.clone(), created: 1_700_000_002, spoken: "Hello.".into(), ..Default::default() });
        block.active = Some(1);
        let check = |project: &SpeechProject, expected: &str| {
            let block = project.blocks().next().unwrap();
            let key = current_key(&p, project, &id).unwrap();
            assert_eq!(keys(&p, project)[&id], key);
            assert_eq!(keys_cached(&p, project)[&id], key);
            assert_eq!(keys_for_listing(&p, project, &[])[&id], key);
            assert_eq!(key_for_text(&p, project, block, &block.text), key);
            assert_eq!(sp::status(project, block, &key), expected);
        };
        check(&project, "ready");
        let mut changed = project.clone();
        changed.chapters[0].blocks[0].takes[0].created = 1_700_000_000;
        check(&changed, "stale");
        check(&project, "ready");
        for change in [0, 1, 2, 3] {
            let mut changed = project.clone();
            let block = &mut changed.chapters[0].blocks[0];
            match change {
                0 => block.text.push_str(" More."),
                1 => block.direction = "Softly".into(),
                2 => changed.settings.voice = Some("Another".into()),
                _ => changed.settings.engine = "higgs".into(),
            }
            check(&changed, "stale");
        }
        std::fs::write(&transcript, "Other words").unwrap();
        check(&project, "stale");
        std::fs::write(&transcript, "Reference").unwrap();
        check(&project, "ready");
        let mut modern = project.clone();
        modern.chapters[0].blocks[0].takes[0].key = precise;
        check(&modern, "ready");
        set_time(1_700_000_000_290);
        check(&modern, "stale");
        set_time(1_700_000_003_000);
        check(&project, "stale");
    }

    #[test]
    fn a_legacy_take_keeps_its_key_only_when_its_recorded_words_match_the_new_projection() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        project.settings.lang = "en".into();
        project.settings.auto_stress = false;
        let mut block = project.chapters[0].blocks[0].clone();
        let voice = project.voice_of(&block);
        let engine = project.engine_of(&block);
        let tag = crate::speech::voice_tag(&p.voices_dir, voice.as_deref());
        let engine = engine_tag(&p, &project, engine);
        let entries = dictionary(&p, &project);
        let (legacy, spoken) = {
            let opts = prep_opts(&p, &project, project.lang_of(&block), project.engine_of(&block), voice.as_deref(), &entries, false);
            let compiled = crate::text::pron_dict::compiled(&entries);
            let prep = preparation::batch_fingerprint(&block.text, &opts, &compiled, &crate::engines::stress::omograph_model(&p.models_root));
            let legacy = sp::synth_key_v1(&project, &block, &tag, &engine, ref_limit(&p.models_root), &prep);
            let spoken = stx::visible(&preparation::prepare(&block.text, &opts).unwrap().engine_text);
            (legacy, spoken)
        };
        block.takes.push(Take { n: 1, key: legacy.clone(), spoken: spoken.clone(), ..Default::default() });
        block.active = Some(1);
        project.chapters[0].blocks[0] = block.clone();

        assert_eq!(block_key(&p, &project, &block).unwrap(), legacy);
        assert_eq!(keys(&p, &project)[&block.id], legacy, "unchanged spoken words preserve a compatible legacy take");
        project.chapters[0].blocks[0].takes[0].spoken = "old projection said different words".into();
        assert_ne!(current_key(&p, &project, &block.id).unwrap(), legacy);
        assert_ne!(keys(&p, &project)[&block.id], legacy, "a different recorded projection remains stale under v2");
    }

    /// A continuation reads the words recorded on the take when it was voiced, never its text projected under today's
    /// rules: a dictionary rule added since would put into the transcript words the audio does not say. A take voiced
    /// before the record says nothing of what its audio spoke and does not continue the block.
    #[test]
    fn a_continuation_reads_the_words_recorded_on_the_take() {
        let block = |id: &str, text: &str| Block { id: id.into(), speaker: "A".into(), text: text.into(), ..Default::default() };
        let mut project = SpeechProject::default();
        project.settings.lang = "en".into();
        project.settings.continuation = true;
        project.dictionary.push(crate::text::pron_dict::Entry { id: "rule".into(), enabled: true, find: "Alice".into(), say: "Maria".into(), ..Default::default() });
        project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![block("a", "Hello Alice."), block("b", "Good night.")] }];
        let second = project.chapters[0].blocks[1].clone();
        // a take voiced before the app kept what its audio says: today's `Alice → Maria` rule would make a transcript its
        // audio never spoke
        project.chapters[0].blocks[0].takes.push(Take { n: 1, text: "Hello Alice.".into(), ..Default::default() });
        project.chapters[0].blocks[0].active = Some(1);
        assert_eq!(sp::continuation_source(&project, &second), None, "a take with no recorded words cannot continue");
        // with its words recorded the take continues the block with exactly them
        project.chapters[0].blocks[0].takes[0].spoken = "Hello Alice.".into();
        let (src, take) = sp::continuation_source(&project, &second).expect("the recorded take continues the block");
        assert_eq!((src.id.as_str(), take.spoken.as_str()), ("a", "Hello Alice."));
        project.chapters[0].blocks[0].takes[0].voice = "Old voice".into();
        project.chapters[0].blocks[0].voice = Some("New voice".into());
        project.chapters[0].blocks[1].voice = Some("New voice".into());
        assert_eq!(sp::continuation_source(&project, &project.chapters[0].blocks[1]), None, "a matching block override cannot make an old-voice take a valid clone reference");
    }

    #[test]
    fn a_continuation_uses_the_source_take_projection_after_the_block_engine_changes() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        let text = "He said (with a smirk) it was fine.";
        let mut project = sp::from_text("Book", text, "Narrator");
        project.settings.lang = "en".into();
        project.settings.continuation = true;
        let target = Block { id: "next".into(), text: "The next sentence.".into(), ..Default::default() };
        project.chapters[0].blocks.push(target);

        let drama = preparation::prepare(
            text,
            &prep_opts(&p, &project, "en", crate::engines::models::DRAMA_TTS, None, &[], false),
        ).unwrap();
        let drama_spoken = expected_spoken(&drama);
        assert_eq!(drama_spoken, "He said it was fine.");
        let higgs = preparation::prepare(text, &prep_opts(&p, &project, "en", "higgs", None, &[], false)).unwrap();
        let higgs_spoken = expected_spoken(&higgs);
        assert!(higgs_spoken.contains("(with a smirk)"), "the Higgs projection keeps its spoken parenthetical: {higgs_spoken}");

        let source = &mut project.chapters[0].blocks[0];
        source.active = Some(1);
        source.takes.push(Take { n: 1, text: text.into(), engine: crate::engines::models::DRAMA_TTS.into(), spoken: drama_spoken.clone(), ..Default::default() });
        project.settings.engine = "higgs".into();
        let (_, take) = sp::continuation_source(&project, &project.chapters[0].blocks[1]).unwrap();
        assert_eq!(take.spoken, drama_spoken, "continuation uses the text saved with the Drama take, not today's engine projection");

        project.chapters[0].blocks[0].takes[0].engine = "higgs".into();
        project.chapters[0].blocks[0].takes[0].spoken = higgs_spoken.clone();
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        let (_, take) = sp::continuation_source(&project, &project.chapters[0].blocks[1]).unwrap();
        assert_eq!(take.spoken, higgs_spoken, "a Higgs take keeps its spoken parenthetical even when the block now uses Drama");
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
        assert_eq!(sp::status(&project, &voiced, &key), "stale", "a take of the old text rules needs a new render");
        // an engine whose adapter did not change keeps the key it had, and its takes stay ready
        project.settings.engine = "higgs".into();
        let b = project.chapters[0].blocks[0].clone();
        let key = keys(&p, &project).remove(&b.id).unwrap();
        assert_eq!(key, sp::synth_key(&project, &b, &crate::speech::voice_tag(&p.voices_dir, None), &engine_tag(&p, &project, "higgs"), ref_limit(&p.models_root), ""));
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

    #[test]
    fn the_key_cache_forgets_the_project_read_longest_ago_not_the_one_just_read() {
        fn ids(cache: &[(String, KeyCache)]) -> Vec<&str> {
            cache.iter().map(|(id, _)| id.as_str()).collect()
        }
        let entry = || KeyCache { settings: String::new(), entries: 0, blocks: Default::default() };
        let mut cache: Vec<(String, KeyCache)> = Vec::new();
        for n in 0..5 {
            remember_keys(&mut cache, format!("book-{n}"), entry());
        }
        assert_eq!(ids(&cache), ["book-1", "book-2", "book-3", "book-4"], "the fifth project pushes out the one read first, and keeps its own keys");
        remember_keys(&mut cache, "book-1".into(), entry());
        assert_eq!(ids(&cache), ["book-2", "book-3", "book-4", "book-1"], "a project read again becomes the newest answer");
    }

    #[test]
    fn qc_keeps_acoustic_notes_when_gigaam_cannot_check_a_german_take() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
        std::fs::create_dir_all(&p.models_root).unwrap();
        std::fs::write(p.models_root.join("active.json"), r#"{"asr_engine":"gigaam","asr":"v4","asr_backend":"cpu","sep_backend":"cpu"}"#).unwrap();
        let mut project = sp::from_files_split("Book", &[("Kapitel.txt".into(), "Guten Tag.".into())], "Narrator", "paragraphs");
        project.settings.qc.heuristics = vec!["edge".into()];
        project.chapters[0].blocks[0].lang = "de".into();
        let keys = keys(&p, &project);
        let dir = takes_dir(&p, "pid");
        std::fs::create_dir_all(&dir).unwrap();
        let samples: Vec<_> = (0..SR).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect();
        crate::audio::wavio::write_mono_f32(&dir.join("edge.wav"), &samples, SR).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        b.takes.push(Take { n: 1, source: "own".into(), file: "edge.wav".into(), key: keys[&b.id].clone(), text: b.text.clone(), duration: 1.0, ..Default::default() });
        b.active = Some(1);
        let made = BTreeMap::from([(b.id.clone(), vec![1])]);
        crate::speech::save(&p.workspace, "pid", &project).unwrap();
        check_takes(&p, "pid", &made, false, false, &|_| {}).unwrap();
        let saved = crate::speech::load(&p.workspace, "pid").unwrap();
        let qc = saved.chapters[0].blocks[0].takes[0].qc.as_ref().unwrap();
        assert_eq!(qc.notes, ["edge", "unsupported_language"]);
        assert!(!qc.text_checked && qc.heard.is_empty());
    }

    #[test]
    fn qc_keeps_only_the_audible_interval_and_preserves_the_file() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("original.wav");
        let mut samples = vec![0.5; SR as usize];
        samples[6000..18000].fill(0.0);
        crate::audio::wavio::write_mono_f32(&file, &samples, SR).unwrap();
        let original = std::fs::read(&file).unwrap();
        let mut take = Take { duration: 1.0, ..Default::default() };
        assert_eq!(CheckAudio::prepare(file.clone(), &take).unwrap().path, file);
        take.cut = Some([0.25, 0.75]);
        let audio = CheckAudio::prepare(file.clone(), &take).unwrap();
        let path = audio.path.clone();
        let (kept, sr) = crate::audio::wavio::read_mono_f32(&path).unwrap();
        assert_eq!(sr, SR);
        assert_eq!(kept.len(), 12000);
        assert!(kept.iter().all(|x| x.abs() < 0.0001));
        drop(audio);
        assert!(!path.exists());
        assert_eq!(std::fs::read(&file).unwrap(), original);
        take.cut = Some([1.1, 1.3]);
        assert!(CheckAudio::prepare(file, &take).is_err());
    }

    #[test]
    fn qc_places_kept_words_on_the_original_timeline_without_rounding_past_a_cut() {
        use crate::voices::ref_pick::Word;
        let take = Take { cut: Some([0.5004, 1.9996]), ..Default::default() };
        let mut words = [
            Word { word: "one".into(), start: 0.0, end: 0.25 },
            Word { word: "two".into(), start: 0.7, end: 1.7 },
        ];
        place_checked_words(&take, &mut words);
        assert_eq!(checked_timings(&take, &words), [("one".into(), 0.5004, 0.75), ("two".into(), 1.2, 1.9996)]);
        let mut current = take.clone();
        current.cut = None;
        assert!(!same_take_check_source(&take, &current));
        place_checked_words(&current, &mut words);
        assert_eq!(words[0].start, 0.5004);
    }

    #[test]
    fn a_tail_is_where_the_sound_ends_in_the_kept_part() {
        let take = Take { n: 1, duration: 4.0, cut: Some([0.5, 3.0]), ..Default::default() };
        // the sound was measured from the start of the kept part: 0.8 s into it is 1.3 s of the take
        let kept = crate::audio::flags::Features { speech_end_s: 0.8, ..Default::default() };
        assert!((used_sound_end(&take, Some(&kept)) - 1.3).abs() < 1e-9, "the start of the cut is added to the sound end");
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 0.2 }];
        assert_eq!(
            crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&kept)), &[0.0]),
            ["tail".to_string()],
            "the sound goes on 1.1 s past the word"
        );
        let words = [crate::voices::ref_pick::Word { word: "да".into(), start: 0.0, end: 1.2 }];
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&kept)), &[0.0]).is_empty());
        let long = crate::audio::flags::Features { speech_end_s: 2.8, ..Default::default() };
        assert!((used_sound_end(&take, Some(&long)) - 3.0).abs() < 1e-9, "the sound end is not past the cut");
        let whole = Take { cut: None, ..take.clone() };
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&whole, Some(&kept)), &[0.0]).is_empty(), "тишина после последнего слова — не звук");
        assert_eq!(crate::audio::qc::timing_issues(&words, whole.duration, &[0.0]), ["tail".to_string()], "старый вызов по длине файла дал бы ложный хвост");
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
        assert!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, Some(&measured)), &[0.0]).is_empty(), "the measured sound ends after the last word");
        assert_eq!(crate::audio::qc::timing_issues(&words, used_sound_end(&take, None), &[0.0]), ["tail".to_string()], "the file end of an unmeasured take is the false tail");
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
        let plan = crate::speech::take_fix::plan_from(&prepared.engine_text, text, "ru", &check, 2.0, pauses.trailing_s);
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
        let plan = crate::speech::take_fix::plan_projected(&b.text, &projected, "en", &check, 2.2, 0.0);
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
            !projection_mismatch_needs_whole(&projected, &whole, &[crate::speech::take_fix::Edit::Cut { from: 1.0, to: 2.0, asked: 0.0 }]),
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
        let cut = [crate::speech::take_fix::Edit::Cut { from: 7.0, to: 10.0, asked: 0.0 }];
        let (total, inner) = surviving_inserted(&old, pauses, &cut, &[]);
        assert!((total - crate::speech::take_fix::KEEP).abs() < 1e-9);
        assert_eq!(inner, 0.0, "the end pause is not silence between the phrases");
        // a sentence voiced again keeps the pauses of its own text, the trailing pause included
        let revoice = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: 0.0, to: 10.0 }];
        assert_eq!(surviving_inserted(&old, pauses, &revoice, &[]), (5.0, 0.0));
        // a tail cut takes no pause elsewhere in the take
        let internal = stx::written_pause("Раз [pause 3s] два");
        let short = Take { n: 2, duration: 8.0, text: "Раз [pause 3s] два".into(), ..Default::default() };
        let tail = [crate::speech::take_fix::Edit::Cut { from: 7.0, to: 8.0, asked: 0.0 }];
        assert_eq!(surviving_inserted(&short, internal, &tail, &[]), (3.0, 3.0));
        // a gap cut takes the pause in the gap it joins
        let gap = [crate::speech::take_fix::Edit::Cut { from: 1.0, to: 5.5, asked: 3.0 }];
        assert_eq!(surviving_inserted(&short, internal, &gap, &[]), (0.0, 0.0));
        // a later repair keeps the predecessor's deductions for the regions it does not touch
        let repaired = Take { n: 5, duration: 8.0, text: "Раз [pause 3s] два".into(), inserted_silence: Some(0.0), inserted_silence_inner: Some(0.0), ..Default::default() };
        let voiced_again = [crate::speech::take_fix::Edit::Revoice { sentence: 0, from: 0.0, to: 3.0 }];
        // but the sentence voiced again puts back the pause it contains
        assert_eq!(surviving_inserted(&repaired, internal, &voiced_again, &[(3.0, 3.0)]), (3.0, 3.0));
        assert_eq!(surviving_inserted(&repaired, internal, &tail, &[]), (0.0, 0.0));
        // a take that recorded its own inserted silence tells the check that, not what its text asks for
        let recorded = Take { n: 3, cut: None, inserted_silence: Some(0.5), ..Default::default() };
        assert_eq!(retained_pause(&recorded, pauses), 0.5);
        // trimming a patched take afterwards must not bring the source text's paces back
        let trimmed_patch = Take { n: 4, cut: Some([0.1, 2.7]), inserted_silence: Some(0.0), ..Default::default() };
        assert_eq!(retained_pause(&trimmed_patch, pauses), 0.0);
    }


    #[test]
    fn a_cut_takes_only_the_pause_its_text_asks_for_at_that_boundary() {
        let take = Take { n: 9, duration: 8.0, text: "Раз [pause 3s] два".into(), inserted_silence: Some(3.0), inserted_silence_inner: Some(3.0), ..Default::default() };
        let pauses = stx::written_pause(&take.text);
        // a cut at an unannotated gap removes no inserted silence: the written pause elsewhere stays in the record
        let unannotated = [crate::speech::take_fix::Edit::Cut { from: 1.0, to: 6.0, asked: 0.0 }];
        assert_eq!(surviving_inserted(&take, pauses, &unannotated, &[]), (3.0, 3.0));
        // the same span at the annotated pause takes it
        let annotated = [crate::speech::take_fix::Edit::Cut { from: 1.0, to: 6.0, asked: 3.0 }];
        assert_eq!(surviving_inserted(&take, pauses, &annotated, &[]), (0.0, 0.0));
        // a mixed repair takes only the annotated part
        let mixed_take = Take { duration: 10.0, ..take.clone() };
        let mixed = [crate::speech::take_fix::Edit::Cut { from: 1.0, to: 6.0, asked: 1.5 }, crate::speech::take_fix::Edit::Cut { from: 7.0, to: 9.0, asked: 0.0 }];
        assert_eq!(surviving_inserted(&mixed_take, pauses, &mixed, &[]), (1.5, 1.5));
    }
    #[test]
    fn a_surviving_edge_pause_is_not_an_inner_allowance() {
        // the patch recorded three seconds of a surviving leading pause but none between its phrases: the length check must
        // not subtract that edge silence from the trimmed sound
        let take = Take { text: "Раз [pause 3s] два".into(), inserted_silence: Some(3.0), inserted_silence_inner: Some(0.0), ..Default::default() };
        let pauses = checked_pauses(&take, &take.text);
        assert_eq!((pauses.inserted_s, pauses.inserted_inner_s), (3.0, 0.0));
    }

    #[test]
    fn an_ellipsis_asks_for_no_inserted_silence_to_subtract() {
        // an ellipsis asks for a pause in the timing checks but writes no silence: a take's own count is zero
        let pauses = stx::written_pause("Было... тихо... было... тихо.");
        assert_eq!(pauses.inserted_s, 0.0);
        let old = Take { n: 1, text: "Было... тихо... было... тихо.".into(), ..Default::default() };
        assert_eq!(surviving_inserted(&old, pauses, &[], &[]), (0.0, 0.0));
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
        assert_eq!(retained_pause(&whole, pauses), 5.0, "the whole file carries the written pause");
        // the file still holds the pause, but the kept part is the words alone: the cut took it away
        let trimmed = Take { n: 1, cut: Some([0.0, 1.4]), ..Default::default() };
        let words_only = crate::audio::flags::Features { raw_s: 1.4, trimmed_s: 1.4, speech_end_s: 1.4, ..Default::default() };
        assert_eq!(kept_silence(&trimmed, pauses, &words_only), 0.0, "the cut took the written pause away: the kept sound is not charged for it");
        // a cut that leaves most of the trailing pause keeps carrying it: a correct reading is no runaway
        let kept_tail = crate::audio::flags::Features { raw_s: 6.3, trimmed_s: 1.4, speech_end_s: 1.4, ..Default::default() };
        let kept = kept_silence(&trimmed, pauses, &kept_tail);
        assert!(kept > 4.8, "the trailing pause inside the kept part is silence the take carries: {kept}");
        let inner = stx::written_pause("Спокойной ночи. [pause 5s] И снова ночь.");
        let trimmed = Take { n: 1, cut: Some([0.5, 4.0]), ..Default::default() };
        let between = crate::audio::flags::Features { raw_s: 3.5, trimmed_s: 3.5, speech_end_s: 3.5, ..Default::default() };
        assert_eq!(kept_silence(&trimmed, inner, &between), 5.0, "a pause between the phrases stays in the kept part");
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

    /// A patch is made from one project snapshot. The edit the window saves while a fix runs is interleaved here: when it
    /// changes the words, the voice, the take the plan repairs, its kept edges or the active take, the patch is refused -
    /// it must not be keyed to words the check never compared or spliced from a take the plan was not made over.
    #[test]
    fn a_patch_planned_from_another_snapshot_is_refused() {
        let _lang = crate::i18n::test_language("en");
        let attempt = |change: &dyn Fn(&SpeechPaths, &str), expected_takes: usize| -> Result<u32, String> {
            let root = tempfile::tempdir().unwrap();
            let p = SpeechPaths { repo_root: root.path().into(), workspace: root.path().join("ws"), voices_dir: root.path().join("voices"), models_root: root.path().join("models") };
            let pid = "0123456789";
            let text = "Привет [pause 3s] мир. Потом ушли.";
            let mut project = SpeechProject { name: "t".into(), ..Default::default() };
            project.settings.auto_stress = false;
            project.chapters = vec![sp::Chapter { id: "c".into(), title: String::new(), blocks: vec![Block { id: "b".into(), text: text.into(), ..Default::default() }] }];
            crate::speech::save(&p.workspace, pid, &project).unwrap();
            std::fs::create_dir_all(takes_dir(&p, pid)).unwrap();
            let key = keys(&p, &project).remove("b").unwrap();
            let take = Take {
                n: 1,
                file: "b-1.flac".into(),
                duration: 5.6,
                key: key.clone(),
                cut: Some([0.0, 5.6]),
                inserted_silence: Some(3.0),
                inserted_silence_inner: Some(3.0),
                ..Default::default()
            };
            crate::speech::edit(&p.workspace, pid, |fresh| {
                let block = fresh.block_mut("b").unwrap();
                block.takes.push(take);
                block.active = Some(1);
            })
            .unwrap();
            let project = crate::speech::load(&p.workspace, pid).unwrap();
            let block = &project.chapters[0].blocks[0];
            let source = patch_source(block, &key, &block.takes[0]);
            change(&p, pid);
            let revision = crate::app::revision(pid);
            let made = commit_patch(&p, pid, "b", &source, &vec![0.2; SR as usize], 3.0, 3.0);
            if made.is_err() {
                assert_eq!(crate::app::revision(pid), revision, "a rejected patch must not save or advance the project revision");
            }
            let after = crate::speech::load(&p.workspace, pid).unwrap();
            let block = &after.chapters[0].blocks[0];
            assert_eq!(block.takes.len(), expected_takes, "only a committed patch writes a take");
            if made.is_ok() {
                let new = block.takes.iter().find(|t| t.n == 2).expect("the patch is a take of the block");
                assert_eq!((new.text.as_str(), new.cut, new.inserted_silence, new.inserted_silence_inner, new.source.as_str()), (text, None, Some(3.0), Some(3.0), "patch"));
                assert_eq!(block.active, Some(2), "the patch becomes the active take");
            }
            made
        };
        // no edit between planning and commit: the patch goes in
        assert_eq!(attempt(&|_, _| {}, 2), Ok(2));
        // the words changed
        assert_eq!(
            attempt(&|p, pid| crate::speech::edit(&p.workspace, pid, |fresh| fresh.chapters[0].blocks[0].text.push('!')).unwrap(), 1),
            Err(t!("speech-fix-changed"))
        );
        // the voice (and so the synthesis key) changed
        assert_eq!(
            attempt(&|p, pid| crate::speech::edit(&p.workspace, pid, |fresh| fresh.settings.engine = crate::engines::supertonic::ENGINE.into()).unwrap(), 1),
            Err(t!("speech-fix-changed"))
        );
        // the repaired take's kept edges moved
        assert_eq!(
            attempt(&|p, pid| crate::speech::edit(&p.workspace, pid, |fresh| fresh.chapters[0].blocks[0].takes[0].cut = Some([0.1, 5.5])).unwrap(), 1),
            Err(t!("speech-fix-changed"))
        );
        // the repaired take was voiced again (another file, same number) under the plan
        assert_eq!(
            attempt(&|p, pid| crate::speech::edit(&p.workspace, pid, |fresh| fresh.chapters[0].blocks[0].takes[0].file = "b-2.flac".into()).unwrap(), 1),
            Err(t!("speech-fix-changed"))
        );
        // another take became the active one
        assert_eq!(
            attempt(
                &|p, pid| crate::speech::edit(&p.workspace, pid, |fresh| {
                    let block = fresh.block_mut("b").unwrap();
                    block.takes.push(Take { n: 2, file: "b-2.flac".into(), ..Default::default() });
                    block.active = Some(2);
                })
                .unwrap(),
                2
            ),
            Err(t!("speech-fix-changed"))
        );
        // no active take at all
        assert_eq!(attempt(&|p, pid| crate::speech::edit(&p.workspace, pid, |fresh| fresh.chapters[0].blocks[0].active = None).unwrap(), 1), Err(t!("speech-fix-changed")));
    }
}
