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
