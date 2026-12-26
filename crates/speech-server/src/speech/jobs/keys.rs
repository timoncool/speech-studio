struct PreparedKey {
    dictionary: std::sync::Arc<crate::text::pron_dict::Compiled>,
    current: String,
    fingerprint: String,
    projection: std::cell::OnceCell<String>,
}

type BlockKeys = std::collections::HashMap<String, (String, PreparedKey)>;

struct KeyBatch<'a> {
    paths: &'a SpeechPaths,
    project: &'a SpeechProject,
    compiled: std::sync::Arc<crate::text::pron_dict::Compiled>,
    sources: std::collections::HashMap<&'a str, (&'a Block, &'a Take)>,
    stress_model: std::cell::OnceCell<Option<String>>,
    limit: f64,
    tags: BTreeMap<(String, Option<String>), preparation::VoiceTag>,
    engines: BTreeMap<String, String>,
    providers: BTreeMap<String, Result<CloudVoice, String>>,
    dictionary_changed: bool,
}

impl<'a> KeyBatch<'a> {
    fn new(paths: &'a SpeechPaths, project: &'a SpeechProject) -> Result<Self, String> {
        let compiled = crate::text::pron_dict::compiled_with_global(&paths.repo_root, &project.dictionary)?;
        Ok(Self {
            paths,
            project,
            compiled,
            sources: sp::continuation_index(project),
            stress_model: std::cell::OnceCell::new(),
            limit: ref_limit(&paths.models_root),
            tags: BTreeMap::new(),
            engines: BTreeMap::new(),
            providers: BTreeMap::new(),
            dictionary_changed: false,
        })
    }

    fn key(&mut self, b: &Block, cache: Option<(&mut BlockKeys, &mut BlockKeys)>) -> String {
        let (p, project) = (self.paths, self.project);
        let own = project.engine_of(b);
        let cloud = crate::engines::is_cloud(own);
        let voice = if cloud {
            let Ok(provider) = self.providers.entry(own.into()).or_insert_with(|| CloudVoice::resolve(p, project, own)) else {
                return invalid_key(b);
            };
            self.engines.entry(own.into()).or_insert_with(|| provider.tag(project, own));
            provider.voice.clone()
        } else {
            project.voice_of(b)
        };
        let engine = self.engines.entry(own.to_string()).or_insert_with(|| engine_tag(p, project, own));
        let tag = self.tags.entry((own.to_string(), voice.clone())).or_insert_with(|| match preset_of(own, voice.as_deref()) {
            Some(preset) => preparation::VoiceTag::preset(preset),
            None if cloud => preparation::VoiceTag::read(&p.voices_dir, None),
            None => preparation::VoiceTag::read(&p.voices_dir, voice.as_deref()),
        });
        let stress = sp::stress_applies(project, b, &b.text);
        let opts = prep_opts(p, project, project.lang_of(b), own, voice.as_deref(), &[], stress);
        let model = if opts.uses_stress_model(&b.text) {
            self.stress_model.get_or_init(|| {
                let model = crate::engines::stress::omograph_model(&p.models_root);
                // RUAccent names tiny2 even when neither model is installed.
                if model == "tiny2" {
                    let tiny = p.models_root.join("ruaccent/nn/nn_omograph/tiny2");
                    if !tiny.join("model.onnx").is_file() || !tiny.join("tokenizer.json").is_file() {
                        return None;
                    }
                }
                Some(model)
            }).as_deref()
        } else {
            None
        };
        let source = if cloud { None } else { self.sources.get(b.id.as_str()).copied() };
        let mut without_ref;
        let b = if cloud && b.own_ref.is_some() {
            without_ref = b.clone();
            without_ref.own_ref = None;
            &without_ref
        } else {
            b
        };
        let indexed = |prep: &str| sp::indexed_key(project, b, &tag.current, engine, self.limit, prep, source);
        let adapter = adapter_revision(own);
        let compute = || {
            #[cfg(test)]
            batch_tests::COMPUTATIONS.set(batch_tests::COMPUTATIONS.get() + 1);
            let mut prep = preparation::fingerprint_compiled(&b.text, &opts, model, &self.compiled);
            if !adapter.is_empty() {
                prep.push('|');
                prep.push_str(adapter);
            }
            if own == crate::engines::models::DRAMA_TTS && drama_speech_changed(&b.text, &opts, &self.compiled) {
                prep.push_str("|drama3-spoken-parentheses");
            }
            PreparedKey {
                dictionary: self.compiled.clone(),
                current: indexed(&prep),
                fingerprint: prep,
                projection: std::cell::OnceCell::new(),
            }
        };
        // Cache preparation, not the compatibility verdict: even a hit must check today's selected take and file time.
        let selected = |prepared: &PreparedKey| {
            let Some(take) = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n)) else {
                return prepared.current.clone();
            };
            if take.key == prepared.current || take.key.len() != 20 {
                return prepared.current.clone();
            }
            let own_ref = b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty());
            let Some(legacy_tag) = tag.legacy(take.created, own_ref) else { return prepared.current.clone() };
            let legacy = sp::indexed_key_v1(project, b, legacy_tag, engine, self.limit, &prepared.fingerprint, source);
            if take.key != legacy || !legacy_take_matches(project, b, take, engine, voice.as_deref()) {
                return prepared.current.clone();
            }
            if let Some(words) = &take.spoken_text {
                let projected = prepared.projection.get_or_init(|| {
                    let draft = crate::text::prep::prepare_compiled(&b.text, &opts.rules(), &self.compiled);
                    projected_words(&draft.prepared.text, &draft.lang, own)
                });
                if words != projected {
                    return prepared.current.clone();
                }
            }
            legacy
        };
        let Some((known, stored)) = cache else { return selected(&compute()) };
        // The base includes the effective reference but trims text; anchored rules see the original whitespace.
        let base = indexed("");
        let inputs = format!("{base}\u{1f}{own:?}\u{1f}{voice:?}\u{1f}{model:?}\u{1f}{adapter}\u{1f}{}", b.text);
        if let Some((_, cached)) = known.get(&b.id).filter(|_| self.dictionary_changed) {
            let before = &cached.dictionary;
            let lang = crate::text::prep::block_lang(&b.text, opts.lang);
            let scope = crate::text::pron_dict::Scope { engine: own, lang: &lang, voice: voice.as_deref() };
            let old = before.candidates(&b.text).into_iter().map(|i| &before.slots[i].entry);
            let new = self.compiled.candidates(&b.text).into_iter().map(|i| &self.compiled.slots[i].entry);
            if old.filter(|e| e.applies(&scope)).ne(new.filter(|e| e.applies(&scope))) {
                known.remove(&b.id);
            }
        }
        let mut prepared = match known.remove(&b.id) {
            Some((before, prepared)) if before == inputs => prepared,
            _ => compute(),
        };
        let key = selected(&prepared);
        prepared.dictionary = self.compiled.clone();
        stored.insert(b.id.clone(), (inputs, prepared));
        key
    }
}

fn legacy_take_matches(project: &SpeechProject, b: &Block, take: &Take, engine: &str, voice: Option<&str>) -> bool {
    use crate::engines::supertonic;

    let own = project.engine_of(b);
    if take.text != b.text || take.direction.trim() != b.direction.trim()
        || take.spoken_lang.as_ref().is_some_and(|lang| *lang != take_language(project, b))
    {
        return false;
    }
    if take.source == "own" {
        return b.own_ref.is_some() && take.engine == own && take.voice == voice.unwrap_or_default();
    }
    if crate::engines::is_cloud(own) {
        return match own {
            "google" | "openrouter" => engine == format!("{}:{}", take.engine, take.voice),
            _ => {
                let settings = &project.settings;
                let name = voice.unwrap_or_default();
                take.engine == format!("{own}:{}", settings.cloud_model.trim()) && take.voice == name
            }
        };
    }
    if take.engine != engine {
        return false;
    }
    let preset = match voice {
        Some(_) => preset_of(own, voice),
        None => crate::engines::get(own).and_then(|e| e.presets.first().map(|p| p.id)),
    };
    let voice_matches = match b.own_ref.as_ref().filter(|r| preset.is_none() && !r.file.is_empty()) {
        Some(r) => take.voice == format!("ref:{}", r.file),
        None => take.voice == preset.or(voice).unwrap_or_default(),
    };
    let params = project.params_of(b);
    if !voice_matches || (params.seed_mode != "random" && take.seed != take_params(params, take.n).seed) {
        return false;
    }
    if own == supertonic::ENGINE {
        // native_speed records cue acceleration relative to the base speed, not the requested speed.
        return params.steps == supertonic::DEFAULT_STEPS && params.speed == supertonic::DEFAULT_SPEED;
    }
    take.temperature == params.temperature && take.top_k == params.top_k
        && take.top_p == params.top_p && take.max_tokens == params.max_tokens
}

fn drama_speech_changed(text: &str, opts: &preparation::Opts, compiled: &crate::text::pron_dict::Compiled) -> bool {
    fn parentheticals(text: &str) -> impl Iterator<Item = &str> {
        static PAIRS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\(([^()（）]+)\)|（([^()（）]+)）").expect("paired Drama parentheses")
        });
        PAIRS.captures_iter(text).map(|pair| {
            let (_, [words]) = pair.extract();
            words
        })
    }

    let mut rules = opts.rules();
    let draft = crate::text::prep::prepare_compiled(text, &rules, compiled);
    let normalized = draft.prepared.steps.iter().any(|step| step.layer == "normalizer");
    let spoken = draft.finish(speech_engines::prepare::adapter(opts.engine)).engine_text;
    if !spoken.contains(['(', '（']) {
        return false;
    }

    // The old rule removed at most 60 characters, but letters introduced by spelling
    // out a number did not turn it into a remark. Compare each surviving pair separately.
    let original = normalized.then(|| {
        rules.normalize = false;
        crate::text::prep::prepare_compiled(text, &rules, compiled)
            .finish(speech_engines::prepare::adapter(opts.engine))
            .engine_text
    });
    let authored = original.as_deref().unwrap_or(&spoken);
    let mut pairs = parentheticals(&spoken).zip(parentheticals(authored));
    pairs.any(|(now, before)| now.chars().count() <= 60 && before.chars().any(char::is_alphabetic))
}

pub(crate) fn keys_checked(p: &SpeechPaths, project: &SpeechProject) -> Result<BTreeMap<String, String>, String> {
    let mut batch = KeyBatch::new(p, project)?;
    Ok(project.blocks().map(|b| (b.id.clone(), batch.key(b, None))).collect())
}

fn block_key(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<String, String> {
    Ok(KeyBatch::new(p, project)?.key(b, None))
}

fn render_preset(project: &SpeechProject, b: &Block) -> Option<String> {
    let engine = project.engine_of(b);
    match project.voice_of(b) {
        Some(voice) => preset_of(engine, Some(&voice)).map(str::to_owned),
        None => crate::engines::get(engine)?.presets.first().map(|p| p.id.to_string()),
    }
}

fn attempt_key(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<(String, Result<Option<tts_host::RenderSnapshot>, String>), String> {
    let mut batch = KeyBatch::new(p, project)?;
    let own = project.engine_of(b);
    let snapshot = tts_host::RenderSnapshot::capture(&p.models_root, own, render_preset(project, b));
    // A ready or approved block can still be skipped when the weights are offline.
    if let Ok(Some(selected)) = &snapshot {
        batch.engines.insert(own.into(), selected.tag());
    }
    Ok((batch.key(b, None), snapshot))
}

fn selected_keys(
    p: &SpeechPaths,
    project: &SpeechProject,
    ids: &std::collections::HashSet<&str>,
) -> Result<BTreeMap<String, String>, String> {
    let mut batch = KeyBatch::new(p, project)?;
    Ok(project
        .blocks()
        .filter(|b| ids.contains(b.id.as_str()))
        .map(|b| (b.id.clone(), batch.key(b, None)))
        .collect())
}

fn invalid_key(b: &Block) -> String {
    let mut marker = String::from("!dictionary-error");
    while b.takes.iter().any(|take| take.key == marker) {
        marker.push('!');
    }
    marker
}

fn invalid_keys(project: &SpeechProject) -> BTreeMap<String, String> {
    eprintln!("speech: synthesis keys unavailable: dictionary read or validation failed");
    project.blocks().map(|b| (b.id.clone(), invalid_key(b))).collect()
}

/// Ключи синтеза всех блоков проекта при нынешних голосах и настройках.
pub fn keys(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
    keys_checked(p, project).unwrap_or_else(|_| invalid_keys(project))
}

/// The synthesis key this block would have if its text were `text`, everything else of the project kept as it is. A
/// fragment or an imported recording is written keyed for the corrected text before the block holds that text, so a
/// failed write cannot leave a corrected script beside a take of the old one.
pub(crate) fn key_for_text(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str) -> String {
    let mut probe = b.clone();
    probe.text = text.to_string();
    probe.active = None;
    block_key(p, project, &probe).unwrap_or_else(|_| {
        eprintln!("speech: synthesis key unavailable: dictionary read or validation failed");
        invalid_key(b)
    })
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
    blocks: BlockKeys,
}

/// How many projects keep their keys: the window walks a handful of books in a row.
const KEYS_CACHE_PROJECTS: usize = 4;

type KeyLru = std::sync::Mutex<Vec<(String, KeyCache)>>;

/// Keeps the answer just read and forgets the one read longest ago. The newest answer must stay: a fifth project that
/// pushed itself out at once would walk all its blocks on every read again.
fn remember_keys(cache: &mut Vec<(String, KeyCache)>, id: String, entry: KeyCache) -> Option<(String, KeyCache)> {
    let replaced = cache.iter().position(|(key, _)| *key == id).map(|at| cache.remove(at));
    cache.push((id, entry));
    if cache.len() > KEYS_CACHE_PROJECTS { Some(cache.remove(0)) } else { replaced }
}

/// Keys for the window: a book of thousands of blocks usually changes a phrase at a time.
pub fn keys_cached(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
    static CACHE: KeyLru = std::sync::Mutex::new(Vec::new());
    keys_cached_in(p, project, &CACHE)
}

fn keys_cached_in(p: &SpeechPaths, project: &SpeechProject, lru: &KeyLru) -> BTreeMap<String, String> {
    let Ok(mut batch) = KeyBatch::new(p, project) else { return invalid_keys(project) };
    let settings_sig = serde_json::to_string(&(project.settings.normalize, &project.settings.normalize_off))
        .expect("serializable normalization settings");
    // There is no pid in a snapshot. Chapter identity separates books created under the same name in one second.
    let chapter = project.chapters.first().map(|c| &c.id);
    let id = format!("{:?}", (&p.workspace, &project.kind, project.created, &project.name, &project.key, chapter));
    let previous = {
        let mut cache = lru.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.iter().position(|(key, _)| *key == id).map(|at| cache.remove(at))
    };
    let previous = previous.filter(|(_, entry)| entry.settings == settings_sig);
    let entries = batch.compiled.content_key().to_string();
    batch.dictionary_changed = previous.as_ref().is_some_and(|(_, entry)| entry.entries != entries);
    let mut known = previous.map(|(_, entry)| entry.blocks).unwrap_or_default();
    let mut out = BTreeMap::new();
    let mut stored = BlockKeys::with_capacity(project.blocks().count());
    for b in project.blocks() {
        out.insert(b.id.clone(), batch.key(b, Some((&mut known, &mut stored))));
    }
    let entry = KeyCache { settings: settings_sig, entries, blocks: stored };
    // A racing reader can publish its own snapshot. Drop displaced block maps outside the lock and return only ours.
    let _displaced = {
        let mut cache = lru.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        remember_keys(&mut cache, id, entry)
    };
    out
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use crate::text::{prep, pron_dict::{self, Entry}};
    use std::fs;

    thread_local! {
        pub(super) static COMPUTATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn counted<T>(expected: usize, read: impl FnOnce() -> T) -> T {
        COMPUTATIONS.set(0);
        let result = read();
        assert_eq!(COMPUTATIONS.get(), expected);
        result
    }

    fn paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(),
            workspace: root.join("workspace"),
            voices_dir: root.join("voices"),
            models_root: root.join("models"),
        }
    }

    fn rule(id: &str, find: &str, say: &str) -> Entry {
        Entry { id: id.into(), find: find.into(), say: say.into(), ..Default::default() }
    }

    fn checked(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
        let all = keys_checked(p, project).unwrap();
        assert_eq!(all.len(), project.blocks().count());
        assert_eq!(keys(p, project), all);
        assert_eq!(keys_cached(p, project), all);
        let ids = project.blocks().map(|b| b.id.as_str()).collect();
        assert_eq!(selected_keys(p, project, &ids).unwrap(), all);
        for b in project.blocks() {
            let key = &all[&b.id];
            assert_eq!(key.len(), 20);
            assert!(key.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
            assert_eq!(&block_key(p, project, b).unwrap(), key);
            assert_eq!(&key_for_text(p, project, b, &b.text), key);
        }
        all
    }

    fn reference(p: &SpeechPaths, project: &SpeechProject, b: &Block, fingerprint: &str) -> String {
        let voice = crate::speech::voice_tag(&p.voices_dir, project.voice_of(b).as_deref());
        let engine = engine_tag(p, project, project.engine_of(b));
        sp::synth_key(project, b, &voice, &engine, ref_limit(&p.models_root), fingerprint)
    }

    fn checked_plain(p: &SpeechPaths, project: &SpeechProject, entries: &[Entry]) -> BTreeMap<String, String> {
        assert!(!project.settings.auto_stress);
        let all = checked(p, project);
        for b in project.blocks() {
            let voice = project.voice_of(b);
            let opts = prep_opts(p, project, project.lang_of(b), project.engine_of(b), voice.as_deref(), entries, false);
            let fingerprint = prep::fingerprint(&b.text, &opts.rules(), None);
            assert_eq!(all[&b.id], reference(p, project, b, &fingerprint));
        }
        all
    }

    #[test]
    fn mixed_book_rechecks_the_selected_recording_and_reference_without_rewriting_either() {
        use std::time::{Duration, UNIX_EPOCH};

        const SECOND: u64 = 1_700_000_000;
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&p.voices_dir).unwrap();
        let audio = p.voices_dir.join("Anna.wav");
        let transcript = p.voices_dir.join("Anna.txt");
        fs::write(&transcript, " Reference. ").unwrap();
        let replace = |seconds, nanos, bytes: &[u8]| {
            fs::write(&audio, bytes).unwrap();
            let time = UNIX_EPOCH + Duration::new(seconds, nanos);
            fs::File::options().write(true).open(&audio).unwrap().set_modified(time).unwrap();
            assert_eq!(fs::metadata(&audio).unwrap().modified().unwrap(), time);
        };
        replace(SECOND, 100, b"abcd");
        let mut project = sp::from_lines("Mixed", "Hello.\nHello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let engine = engine_tag(&p, &project, "higgs");
        let hash = blake3::hash(b"Reference.");
        let legacy = blake3::hash(format!(
            "speech-key-v1\x1fHello.\x1f\x1fAnna|4|{SECOND}|{hash}\x1f{engine}\x1f1.000|50|0.950|random|12.0\x1fauto\x1f"
        ).as_bytes()).to_hex()[..20].to_string();
        let modern = blake3::hash(format!(
            "speech-key-v2\x1fHello.\x1f\x1fAnna|4|{SECOND}.000000100|{hash}\x1f{engine}\x1f1|50|0.95|0|random|12\x1fauto\x1f"
        ).as_bytes()).to_hex()[..20].to_string();
        for (index, b) in project.chapters[0].blocks.iter_mut().enumerate() {
            let file = format!("{index}.flac");
            fs::write(dir.join(&file), b"test").unwrap();
            let take = Take {
                n: 1, file, text: b.text.clone(), spoken_text: Some(b.text.clone()), spoken_lang: Some("auto".into()),
                engine: engine.clone(), voice: "Anna".into(), seed: 777, temperature: 1.0, top_k: 50, top_p: 0.95,
                key: if index == 0 { legacy.clone() } else { modern.clone() },
                created: SECOND + 1, source: "synth".into(), native_speed: 1.0, ..Default::default()
            };
            b.takes = vec![take.clone(), Take { n: 2, created: SECOND, ..take }];
            b.active = Some(1);
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let path = crate::speech::project_path(&p.workspace, &pid);
        let before = fs::read(&path).unwrap();
        let check = |book: &SpeechProject, states: [&str; 2]| {
            let all = keys(&p, book);
            assert_eq!(keys_checked(&p, book).unwrap(), all);
            assert_eq!(keys_cached(&p, book), all);
            assert_eq!(keys_cached(&p, book), all);
            assert_eq!(keys_cached_in(&p, book, &KeyLru::default()), all);
            let mut problems = Vec::new();
            for (b, state) in book.blocks().zip(states) {
                let key = &all[&b.id];
                assert_eq!(&block_key(&p, book, b).unwrap(), key);
                assert_eq!(sp::status_for(book, b, key), state);
                if state != "ready" {
                    problems.push(json!({ "block": b.id, "state": state }));
                }
            }
            assert_eq!(export_check(&p, &pid, book), problems);
            all
        };
        let first = &project.chapters[0].blocks[0];
        let initial = check(&project, ["ready", "ready"]);
        assert_eq!(initial[&first.id], legacy);
        assert_eq!(key_for_text(&p, &project, first, &first.text), modern);
        let reopened = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(check(&reopened, ["ready", "ready"]), initial);
        for change in 0..11 {
            let mut edited = project.clone();
            let b = &mut edited.chapters[0].blocks[0];
            match change {
                0 => b.active = Some(2),
                1 => b.takes[0].key.replace_range(..1, "x"),
                2 => b.takes[0].created = SECOND - 1,
                3 => b.takes[0].spoken_text = Some("Different.".into()),
                4 => b.takes[0].voice = "Other".into(),
                5 => b.takes[0].engine = "higgs:other".into(),
                6 => b.takes[0].text = "Different.".into(),
                7 => b.params = Some(tts_host::Params { max_tokens: 512, ..Default::default() }),
                8 => b.params = Some(tts_host::Params { temperature: 1.0001, ..Default::default() }),
                9 => b.params = Some(tts_host::Params { top_p: 0.9501, ..Default::default() }),
                _ => b.text = "Different.".into(),
            }
            assert_eq!(check(&edited, ["stale", "ready"])[&first.id],
                key_for_text(&p, &edited, &edited.chapters[0].blocks[0], &edited.chapters[0].blocks[0].text));
        }
        let mut approved = project.clone();
        let b = &mut approved.chapters[0].blocks[0];
        b.review = "approved".into();
        b.approved_take = Some(2);
        b.active = Some(2);
        check(&approved, ["ready", "ready"]);
        replace(SECOND, 200, b"efgh");
        check(&project, ["ready", "stale"]);
        replace(SECOND, 0, b"abcd");
        check(&project, ["ready", "stale"]);
        replace(SECOND + 2, 0, b"efgh");
        check(&project, ["stale", "stale"]);
        check(&approved, ["ready", "stale"]);
        approved.chapters[0].blocks[0].active = Some(1);
        check(&approved, ["stale", "stale"]);
        replace(SECOND, 100, b"abcd");
        fs::write(&transcript, "Other.").unwrap();
        check(&project, ["stale", "stale"]);
        fs::write(&transcript, "Reference.").unwrap();
        assert_eq!(check(&project, ["ready", "ready"]), initial);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read(&audio).unwrap(), b"abcd");
        fs::remove_file(&audio).unwrap();
        check(&project, ["stale", "stale"]);
    }

    #[test]
    fn legacy_references_presets_and_attempt_seeds_use_recorded_evidence() {
        use crate::engines::supertonic;

        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        let engine = engine_tag(&p, &project, "higgs");
        let b = &mut project.chapters[0].blocks[0];
        b.own_ref = Some(sp::OwnRef { file: "own.wav".into(), text: "Sample.".into(), whole: true });
        let key = sp::indexed_key_v1(&project, &project.chapters[0].blocks[0], "base", &engine, 12.0, "", None);
        let b = &mut project.chapters[0].blocks[0];
        b.active = Some(2);
        b.takes.push(Take {
            n: 2, text: b.text.clone(), key, engine, voice: "ref:own.wav".into(), seed: 0,
            temperature: 1.0, top_k: 50, top_p: 0.95, ..Default::default()
        });
        let state = |book: &SpeechProject| {
            let b = &book.chapters[0].blocks[0];
            let key = block_key(&p, book, b).unwrap();
            assert_eq!(keys_cached(&p, book)[&b.id], key);
            sp::status_for(book, b, &key)
        };
        assert_eq!(state(&project), "ready");
        project.chapters[0].blocks[0].own_ref.as_mut().unwrap().whole = false;
        assert_eq!(state(&project), "stale");
        project.chapters[0].blocks[0].own_ref.as_mut().unwrap().whole = true;
        for (mode, seed) in [("inc", tts_host::SEED_RANGE - 1), ("dec", 1)] {
            project.settings.params.seed_mode = mode.into();
            project.settings.params.seed = seed;
            assert_eq!(state(&project), "ready");
            project.settings.params.seed = 17;
            assert_eq!(state(&project), "stale");
        }
        project.settings.params.seed_mode = "random".into();
        assert_eq!(state(&project), "ready");
        project.settings.engine = supertonic::ENGINE.into();
        project.settings.voice = Some("F1".into());
        project.chapters[0].blocks[0].own_ref = None;
        let engine = engine_tag(&p, &project, supertonic::ENGINE);
        let key = sp::indexed_key_v1(&project, &project.chapters[0].blocks[0], "preset:F1", &engine, 12.0, "", None);
        let take = &mut project.chapters[0].blocks[0].takes[0];
        take.voice = "F1".into();
        take.engine = engine;
        take.key = key;
        take.native_speed = 1.0;
        assert_eq!(state(&project), "ready");
        project.settings.params.steps += 1;
        assert_eq!(state(&project), "stale");
        project.settings.params.steps = supertonic::DEFAULT_STEPS;
        project.settings.params.speed += 0.0001;
        assert_eq!(state(&project), "stale");
    }

    #[test]
    fn selected_continuations_use_the_full_book_and_only_changed_inputs_need_preparation() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let mut project = sp::from_marked_text("t", "# One\nPrior.\n\nSource.\n# Two\ncot\n\nTail.", "Narrator");
        project.settings.auto_stress = false;
        project.settings.continuation = true;
        project.dictionary.push(Entry { kind: "regex".into(), ..rule("cot", "^cot$", "cat") });
        for b in &mut project.chapters[0].blocks {
            b.takes = ["one.wav", "one.wav", "two.wav"].into_iter().enumerate().map(|(i, file)| {
                Take { n: i as u32 + 1, file: file.into(), ..Default::default() }
            }).collect();
            b.active = Some(1);
        }
        let target = &project.chapters[1].blocks[0];
        let id = target.id.clone();
        let verify = |project: &SpeechProject, changed| {
            let all = checked_plain(&p, project, &project.dictionary);
            assert_eq!(counted(changed, || keys_cached_in(&p, project, &lru)), all);
            assert_eq!(counted(0, || keys_cached_in(&p, project, &lru)), all);
            all[&id].clone()
        };
        let first = verify(&project, 4);
        let ids = std::collections::HashSet::from([id.as_str()]);
        let selected = counted(1, || selected_keys(&p, &project, &ids).unwrap());
        assert_eq!(selected, BTreeMap::from([(id.clone(), first.clone())]));
        assert_eq!(counted(1, || block_key(&p, &project, target).unwrap()), first);
        let corrected = counted(1, || key_for_text(&p, &project, target, " cot"));
        assert_eq!(target.text, "cot");
        assert_eq!(corrected, reference(&p, &project, &Block { text: " cot".into(), ..target.clone() }, ""));
        assert_ne!(corrected, first);
        project.chapters[1].blocks[0].text = " cot".into();
        assert_eq!(verify(&project, 1), corrected);

        project.chapters[0].blocks[1].active = Some(2);
        assert_eq!(verify(&project, 0), corrected, "same source and file");
        project.chapters[0].blocks[1].hidden = true;
        assert_ne!(verify(&project, 1), corrected, "different source, same file");
        project.chapters[0].blocks[1].hidden = false;
        assert_eq!(verify(&project, 1), corrected);
        project.chapters[0].blocks[1].active = Some(3);
        assert_ne!(verify(&project, 1), corrected, "same source, different file");
        project.chapters[1].blocks[0].own_ref = Some(sp::OwnRef { file: "own.wav".into(), ..Default::default() });
        let own = verify(&project, 1);
        project.chapters[0].blocks[1].active = None;
        assert_eq!(verify(&project, 0), own);
        project.chapters[1].blocks[0].own_ref = None;
        assert_ne!(verify(&project, 1), corrected, "no active take masks the earlier source");
        project.chapters[0].blocks[1].active = Some(1);
        assert_eq!(verify(&project, 1), corrected);
        project.chapters[1].blocks[0].voice = Some("Anna".into());
        assert_ne!(verify(&project, 2), corrected, "the tail also gains a source");
    }

    #[test]
    fn five_continuing_books_created_together_keep_four_distinct_cache_slots() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let books: Vec<_> = (0..5).map(|i| {
            let mut project = sp::from_lines("same", "First.\nSecond.", "Narrator");
            project.created = 123;
            project.settings.continuation = true;
            let b = &mut project.chapters[0].blocks[0];
            b.takes.push(Take { n: 1, file: format!("{i}.wav"), ..Default::default() });
            b.active = Some(1);
            project
        }).collect();
        for (i, changed) in [(0, 2), (1, 2), (2, 2), (3, 2), (1, 0), (4, 2), (1, 0), (0, 2), (0, 0)] {
            let project = &books[i];
            let expected: BTreeMap<_, _> = project.blocks().map(|b| (b.id.clone(), reference(&p, project, b, ""))).collect();
            assert_eq!(counted(changed, || keys_cached_in(&p, project, &lru)), expected);
        }
        assert_eq!(lru.lock().unwrap().len(), 4);
    }

    #[test]
    fn racing_reads_return_their_own_continuation_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let mut a = sp::from_lines("book", "First.\ncot", "Narrator");
        a.settings.continuation = true;
        a.settings.auto_stress = false;
        a.dictionary.push(Entry { kind: "regex".into(), ..rule("cot", "^cot$", "cat") });
        let source = &mut a.chapters[0].blocks[0];
        source.takes.push(Take { n: 1, file: "one.wav".into(), ..Default::default() });
        source.active = Some(1);
        let mut b = a.clone();
        b.chapters[0].blocks[0].takes[0].file = "two.wav".into();
        b.chapters[0].blocks[1].text = " cot".into();
        let before = checked_plain(&p, &a, &a.dictionary);
        let after = checked_plain(&p, &b, &b.dictionary);
        assert_ne!(before, after);
        let start = std::sync::Barrier::new(2);
        let read = |project, expected: &BTreeMap<_, _>| {
            start.wait();
            for _ in 0..16 {
                assert_eq!(&keys_cached_in(&p, project, &lru), expected);
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(|| read(&a, &before));
            scope.spawn(|| read(&b, &after));
        });
        assert_eq!(keys_cached_in(&p, &b, &lru), after);
        assert_eq!(counted(0, || keys_cached_in(&p, &b, &lru)), after);
    }

    #[test]
    fn first_changes_only_the_matching_paragraph_with_a_valid_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "First paragraph.\n\nSecond paragraph.", "Narrator");
        project.settings.auto_stress = false;
        let before = checked_plain(&p, &project, &[]);
        project.dictionary.push(rule("first", "First", "First!"));
        let after = checked_plain(&p, &project, &project.dictionary);
        let blocks = &project.chapters[0].blocks;
        assert_ne!(before[&blocks[0].id], after[&blocks[0].id]);
        assert_eq!(before[&blocks[1].id], after[&blocks[1].id]);
        assert_eq!(checked_plain(&p, &project.clone(), &project.dictionary), after);
    }

    #[test]
    fn leading_space_in_a_correction_breaks_the_anchor_only_for_that_block() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "cot\n\nOther.", "Narrator");
        project.settings.auto_stress = false;
        project.dictionary.push(Entry { kind: "regex".into(), ..rule("cot", "^cot$", "cat") });
        let before = checked_plain(&p, &project, &project.dictionary);
        let corrected = key_for_text(&p, &project, &project.chapters[0].blocks[0], " cot");
        project.chapters[0].blocks[0].text = " cot".into();
        let after = checked_plain(&p, &project, &project.dictionary);
        let blocks = &project.chapters[0].blocks;
        assert_eq!(corrected, after[&blocks[0].id]);
        assert_eq!(corrected, reference(&p, &project, &blocks[0], ""));
        assert_ne!(before[&blocks[0].id], corrected);
        assert_eq!(before[&blocks[1].id], after[&blocks[1].id]);
    }

    #[test]
    fn one_snapshot_keeps_unicode_matches_and_project_priority_until_the_next_batch() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "α\u{345}\n\nα\u{345}\n\nOther.", "Narrator");
        project.settings.auto_stress = false;
        project.settings.continuation = true;
        let source = &mut project.chapters[0].blocks[0];
        source.takes.push(Take { n: 1, file: "one.wav".into(), ..Default::default() });
        source.active = Some(1);
        project.dictionary = vec![rule("same", "αι", "first"), rule("second", "αι", "second")];
        let mut global = rule("same", "αι", "one");
        let path = pron_dict::global_path(&p.repo_root);
        pron_dict::save_global(&p.repo_root, std::slice::from_ref(&global)).unwrap();
        let original_len = fs::metadata(&path).unwrap().len();
        let before = checked_plain(&p, &project, &dictionary(&p, &project));
        let blocks = &project.chapters[0].blocks;
        let mut batch = KeyBatch::new(&p, &project).unwrap();
        let opts = prep_opts(&p, &project, "auto", "higgs", None, &[], false);
        assert_eq!(prep::prepare_compiled(&blocks[0].text, &opts.rules(), &batch.compiled).prepared.text, "first");
        assert_eq!(batch.key(&blocks[0], None), before[&blocks[0].id]);
        global.say = "two".into();
        pron_dict::save_global(&p.repo_root, &[global]).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), original_len);
        assert_eq!(batch.key(&blocks[1], None), before[&blocks[1].id]);
        let changed = checked_plain(&p, &project, &dictionary(&p, &project));
        assert_ne!(changed[&blocks[1].id], before[&blocks[1].id]);
        assert_eq!(changed[&blocks[2].id], before[&blocks[2].id]);
        project.dictionary.swap(0, 1);
        let reordered = checked_plain(&p, &project, &dictionary(&p, &project));
        assert_ne!(reordered[&blocks[0].id], changed[&blocks[0].id]);
        assert_eq!(reordered[&blocks[2].id], changed[&blocks[2].id]);
        project.dictionary[0].say = "edited".into();
        let edited = checked_plain(&p, &project, &dictionary(&p, &project));
        assert_ne!(edited[&blocks[1].id], reordered[&blocks[1].id]);
        assert_eq!(edited[&blocks[2].id], reordered[&blocks[2].id]);
    }

    #[test]
    fn a_bad_dictionary_cannot_return_a_cached_or_ready_take_and_recovers_in_place() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "cat\n\nOther.", "Narrator");
        project.settings.auto_stress = false;
        pron_dict::save_global(&p.repo_root, &[rule("cat", "cat", "one")]).unwrap();
        let before = checked(&p, &project);
        for b in &mut project.chapters[0].blocks {
            b.takes.push(Take { n: 1, key: before[&b.id].clone(), ..Default::default() });
            b.takes.push(Take { n: 2, ..Default::default() });
            b.active = Some(1);
        }
        let path = pron_dict::global_path(&p.repo_root);
        fs::write(&path, "{").unwrap();
        let error = keys_checked(&p, &project).unwrap_err();
        assert!(error.contains(&path.display().to_string()));
        let b = &project.chapters[0].blocks[1];
        let id = b.id.clone();
        let ids = std::collections::HashSet::from([id.as_str()]);
        assert_eq!(counted(0, || block_key(&p, &project, b)).unwrap_err(), error);
        assert_eq!(counted(0, || selected_keys(&p, &project, &ids)).unwrap_err(), error);
        assert_eq!(selected_keys(&p, &project, &Default::default()).unwrap_err(), error);
        let failed = keys_cached(&p, &project);
        for b in &mut project.chapters[0].blocks {
            assert_eq!(sp::status(b, &failed[&b.id]), "stale");
            b.takes.push(Take { n: 3, key: failed[&b.id].clone(), ..Default::default() });
            b.active = Some(3);
        }
        let direct = keys(&p, &project);
        let cached = keys_cached(&p, &project);
        for b in project.blocks() {
            for marker in [&direct[&b.id], &cached[&b.id], &key_for_text(&p, &project, b, "corrected")] {
                assert!(!marker.is_empty() && !marker.bytes().all(|byte| byte.is_ascii_hexdigit()));
                assert!(b.takes.iter().all(|take| &take.key != marker));
                assert_eq!(sp::status_for(&project, b, marker), "stale");
            }
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "{");
        assert!(!p.workspace.exists());
        let repaired = rule("cat", "cat", "two");
        pron_dict::save_global(&p.repo_root, std::slice::from_ref(&repaired)).unwrap();
        let after = checked_plain(&p, &project, &[repaired]);
        let blocks = &project.chapters[0].blocks;
        assert_ne!(before[&blocks[0].id], after[&blocks[0].id]);
        assert_eq!(before[&blocks[1].id], after[&blocks[1].id]);
        project.dictionary.push(rule("", "cat", "invalid"));
        assert!(keys_checked(&p, &project).is_err());
        assert!(block_key(&p, &project, &blocks[1]).is_err());
        assert!(selected_keys(&p, &project, &ids).is_err());
        assert_ne!(keys_cached(&p, &project), after);
    }

    #[test]
    fn correction_and_cache_follow_the_stress_model_only_for_the_russian_continuation() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let mut project = sp::from_lines("t", "First.\nNext.", "Narrator");
        project.settings.continuation = true;
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        let source = &mut project.chapters[0].blocks[0];
        source.takes.push(Take { n: 1, file: "first.wav".into(), ..Default::default() });
        source.active = Some(1);
        let corrected = "Замок.";
        let mut edited = project.clone();
        edited.chapters[0].blocks[1].text = corrected.into();
        let target = &edited.chapters[0].blocks[1];
        let opts = prep_opts(&p, &edited, "auto", &edited.settings.engine, None, &[], true);
        for model in [None, Some("tiny2"), Some("big_poetry")] {
            if let Some(name) = model {
                let dir = p.models_root.join("ruaccent/nn/nn_omograph").join(name);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("model.onnx"), b"").unwrap();
                fs::write(dir.join("tokenizer.json"), b"").unwrap();
            }
            let fingerprint = prep::fingerprint(corrected, &opts.rules(), model);
            let expected = reference(&p, &edited, target, &fingerprint);
            assert_eq!(key_for_text(&p, &project, &project.chapters[0].blocks[1], corrected), expected);
            let all = checked(&p, &edited);
            assert_eq!(all[&target.id], expected);
            assert_eq!(counted(if model.is_none() { 2 } else { 1 }, || keys_cached_in(&p, &edited, &lru)), all);
        }
    }

    #[test]
    fn only_a_russian_stress_reader_follows_complete_model_pairs() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "Замок.\n\nЗамок.\n\nЗамок.\n\nЗамок.", "Narrator");
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        project.chapters[0].blocks[1].engine = Some(crate::engines::qwen_tts::ENGINE.into());
        project.chapters[0].blocks[2].lang = "en".into();
        project.chapters[0].blocks[3].engine = Some(crate::engines::models::DRAMA_TTS.into());
        let mut off = project.clone();
        off.settings.auto_stress = false;
        let disabled = checked(&p, &off);
        let missing = checked(&p, &project);
        let blocks = &project.chapters[0].blocks;
        assert_ne!(missing[&blocks[1].id], disabled[&blocks[1].id], "base auto-stress flag");
        assert_eq!(missing[&blocks[2].id], disabled[&blocks[2].id]);
        let models = p.models_root.join("ruaccent/nn/nn_omograph");
        let tiny = models.join("tiny2");
        let big = models.join("big_poetry");
        fs::create_dir_all(&tiny).unwrap();
        fs::write(tiny.join("model.onnx"), b"").unwrap();
        assert_eq!(checked(&p, &project), missing);
        let mut batch = KeyBatch::new(&p, &project).unwrap();
        assert_eq!(batch.key(&blocks[0], None), missing[&blocks[0].id]);
        fs::write(tiny.join("tokenizer.json"), b"").unwrap();
        assert_eq!(batch.key(&blocks[0], None), missing[&blocks[0].id]);
        let small = checked(&p, &project);
        fs::create_dir_all(&big).unwrap();
        fs::write(big.join("tokenizer.json"), b"").unwrap();
        assert_eq!(checked(&p, &project), small);
        fs::write(big.join("model.onnx"), b"").unwrap();
        let large = checked(&p, &project);
        assert_eq!(checked(&p, &off), disabled);
        assert_ne!(small[&blocks[0].id], missing[&blocks[0].id]);
        assert_ne!(large[&blocks[0].id], small[&blocks[0].id]);
        for b in &blocks[1..] {
            assert_eq!(small[&b.id], missing[&b.id]);
            assert_eq!(large[&b.id], missing[&b.id]);
        }
        fs::remove_file(big.join("tokenizer.json")).unwrap();
        assert_eq!(checked(&p, &project), small);
        fs::remove_file(tiny.join("model.onnx")).unwrap();
        assert_eq!(checked(&p, &project), missing);
    }

    #[test]
    fn drama_keeps_the_remark_revision_except_where_words_are_now_spoken() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "До и после.\n\nДо (тихо) и после.\n\nДо (громкий голос) и после.", "Narrator");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.settings.auto_stress = false;
        let all = checked(&p, &project);
        for (index, b) in project.blocks().enumerate() {
            let previous = reference(&p, &project, b, "|drama3-remark-v1");
            assert_ne!(all[&b.id], reference(&p, &project, b, ""));
            assert_eq!(all[&b.id] != previous, index == 2);
        }
    }

    #[test]
    fn drama_preserves_already_spoken_numbers_and_long_parentheticals() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let engine = crate::engines::models::DRAMA_TTS;
        let mut project = sp::from_text("t", "Текст.", "Narrator");
        project.settings.engine = engine.into();
        project.settings.auto_stress = false;
        project.settings.lang = "ru".into();
        let sixty = "слово ".repeat(9) + "голоса";
        assert_eq!(sixty.chars().count(), 60);
        for (text, changed) in [
            ("В 2020 (2020) году.".to_string(), false),
            ("В 2020 （2020） году.".to_string(), false),
            ("В (2020) году (тихо) сказал.".to_string(), false),
            (format!("До ({sixty}а) и после."), false),
            (format!("До （{sixty}а） и после."), false),
            (format!("До ({sixty}) и после."), true),
            ("До （громкий голос） и после.".to_string(), true),
            ("В (2020) году (громкий голос) сказал.".to_string(), true),
            ("До (громкий голос 2020) и после.".to_string(), true),
        ] {
            project.chapters[0].blocks[0].text = text;
            for normalize in [false, true] {
                project.settings.normalize = normalize;
                let b = &project.chapters[0].blocks[0];
                let opts = prep_opts(&p, &project, "ru", engine, None, &[], false);
                let fingerprint = prep::fingerprint(&b.text, &opts.rules(), None);
                let previous = reference(&p, &project, b, &format!("{fingerprint}|drama3-remark-v1"));
                let current = checked(&p, &project);
                assert_eq!(current[&b.id] != previous, changed, "{} normalize={normalize}", b.text);
            }
        }
    }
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
    if crate::engines::is_cloud(engine) {
        match CloudVoice::resolve(p, project, engine) {
            Ok(provider) => provider.tag(project, engine),
            Err(error) => format!("!{engine}: {error}"),
        }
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

pub(super) fn checked_dictionary(p: &SpeechPaths, project: &SpeechProject) -> Result<Vec<crate::text::pron_dict::Entry>, String> {
    use crate::text::pron_dict;
    let snapshot = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    Ok(snapshot.slots.iter().map(|slot| slot.entry.clone()).collect())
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
