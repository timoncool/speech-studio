//! Распознавание одного файла выбранным в настройках ASR: Parakeet, а язык, которого он не знает, — Whisper.
//! Общее для текста рефа голоса и проверки озвучки.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::app::localize::Localize;
use crate::engines::models::{self, AsrChoice};
use crate::engines::asr::{planned_engine, ServerPlan};
use crate::voices::ref_pick::Word;

pub struct Heard {
    pub text: String,
    pub words: Vec<Word>,
}

const REFERENCE_MODELS: &[(&str, &str, &str)] = &[
    ("parakeet-v3", "parakeet", "int8"),
    ("parakeet-ultra", "parakeet", "ultra-int8"),
    ("nemotron", "nemotron", ""),
    ("crisperwhisper-turbo", "whisper", ""),
    ("gigaam-v4", "gigaam", "v4"),
    ("gigaam-multilingual", "gigaam", "multilingual"),
];

pub(crate) fn parse_reference_asr(raw: Option<&Value>) -> Result<Option<String>, String> {
    match raw {
        None => Ok(None),
        Some(Value::String(id)) if id == "auto" => Ok(None),
        Some(Value::String(id)) if REFERENCE_MODELS.iter().any(|m| m.0 == id) => Ok(Some(id.clone())),
        _ => Err(t!("voice-reference-asr-invalid")),
    }
}

fn reference_id(choice: &AsrChoice) -> &'static str {
    match choice {
        AsrChoice::Ggml { model, .. } | AsrChoice::Server { model, .. } => model.id,
        AsrChoice::CrisperWhisper { .. } => "crisperwhisper-turbo",
    }
}

fn component_ready(repo: &Path, manifest: &[crate::setup::Component], id: &str) -> bool {
    manifest.iter().find(|c| c.id == id).is_some_and(|c| crate::setup::component_status(repo, c).installed)
}

fn tcpp_ready(repo: &Path, build: crate::engines::tcpp_asr::Build, weights: &str) -> bool {
    use crate::engines::tcpp_asr::Build;
    let manifest = crate::setup::manifest();
    let ready = |id: &str| component_ready(repo, &manifest, id);
    ready(weights) && ready(build.dir()) && match build {
        Build::Cuda => ready("cuda-runtime"),
        Build::Cuda12 => ready("cuda12-runtime"),
        Build::Cpu | Build::Vulkan => true,
    }
}

fn server_ready(exe: &Path, external: bool, managed_ready: impl FnOnce() -> bool) -> bool {
    exe.is_file() && (external || managed_ready())
}

fn server_weights_ready(
    repo: &Path, manifest: &[crate::setup::Component], spec: &AsrChoice, external_whisper: Option<&Path>,
) -> bool {
    match spec {
        AsrChoice::Server { model, .. } => component_ready(repo, manifest, model.component),
        AsrChoice::CrisperWhisper { .. } => {
            let id = reference_id(spec);
            let Some(dir) = external_whisper else { return component_ready(repo, manifest, id) };
            // The read-only override is not under setup's models root. Check the
            // same pinned files in the directory that audio.cpp will actually open.
            let prefix = Path::new("models").join(crate::engines::acpp::CRISPERWHISPER_DIR);
            manifest.iter().find(|c| c.id == id).is_some_and(|c| !c.files.is_empty() && c.files.iter().all(|file| {
                Path::new(file.dest_rel).strip_prefix(&prefix).is_ok_and(|rel| {
                    dir.join(rel).metadata().is_ok_and(|m| m.is_file() && m.len() == file.size)
                })
            }))
        }
        AsrChoice::Ggml { .. } => false,
    }
}

fn reference_installed(repo: &Path, root: &Path, spec: &AsrChoice) -> bool {
    use crate::engines::acpp;
    check_installed(root, spec).is_ok() && match spec {
        AsrChoice::Ggml { build, model, .. } => tcpp_ready(repo, *build, model.component),
        AsrChoice::Server { choice, .. } | AsrChoice::CrisperWhisper { choice, .. } => {
            let manifest = crate::setup::manifest();
            let whisper = acpp::crisperwhisper_dir(root);
            let external = (whisper != root.join(acpp::CRISPERWHISPER_DIR)).then_some(whisper.as_path());
            server_weights_ready(repo, &manifest, spec, external) && acpp::build_for(choice).is_ok_and(|build| {
                acpp::program(repo, build).is_ok_and(|program| server_ready(&program.path, program.external,
                    || (program.managed || component_ready(repo, &manifest, acpp::component(build)))
                        && program.ready(repo, build)))
            })
        }
    }
}

struct ReferenceCatalog<'a> {
    repo: &'a Path,
    root: &'a Path,
    resolve: fn(&Path, &Path, &Value) -> AsrChoice,
    installed: &'a dyn Fn(&Path, &Path, &AsrChoice) -> bool,
    label: fn(&AsrChoice) -> String,
}

impl<'a> ReferenceCatalog<'a> {
    fn local(repo: &'a Path, root: &'a Path) -> Self {
        Self { repo, root, resolve: models::resolve_asr_choice, installed: &reference_installed, label: AsrChoice::label }
    }

    fn available(&self, spec: &AsrChoice) -> bool {
        (self.installed)(self.repo, self.root, spec)
    }

    fn choices(&self, lang: &str, requested: Option<&str>) -> Vec<AsrChoice> {
        let mut selection = models::load_selection(self.root);
        let preferred = reference_id(&(self.resolve)(self.repo, self.root, &selection));
        let mut choices = Vec::new();
        for &(id, engine, variant) in REFERENCE_MODELS {
            if requested.is_some_and(|r| r != id) {
                continue;
            }
            selection["asr_engine"] = json!(engine);
            selection["asr"] = json!(variant);
            let spec = (self.resolve)(self.repo, self.root, &selection);
            // The general resolver can substitute Parakeet for a missing Whisper.
            if reference_id(&spec) == id && spec.knows(lang) && self.available(&spec) {
                choices.push(spec);
            }
        }
        choices.sort_by_key(|c| reference_id(c) != preferred);
        choices
    }

    fn options(&self, lang: &str) -> Value {
        let lang = reference_language(lang);
        if lang.is_empty() {
            return json!({"language":null,"models":[],"preferred":null});
        }
        let choices = self.choices(&lang, None);
        let models: Vec<_> = choices.iter().map(|c| json!({"id":reference_id(c),"label":(self.label)(c)})).collect();
        json!({"language":lang,"models":models,"preferred":choices.first().map(reference_id)})
    }
}

pub(crate) fn reference_language(raw: &str) -> String {
    let code = raw.trim().split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
    if code == "auto" { String::new() } else { code }
}

pub(crate) fn reference_asr_options(repo: &Path, root: &Path, lang: &str) -> Result<Value, String> {
    Ok(ReferenceCatalog::local(repo, root).options(lang))
}

fn confident_language(ranked: &[(String, f32)]) -> Result<String, String> {
    let invalid = || t!("voice-reference-language-needed");
    let [(first, score), (_, second), ..] = ranked else { return Err(invalid()) };
    let mut codes = std::collections::HashSet::new();
    if *score < 0.65 || *score < second + 0.25 || ranked.windows(2).any(|w| w[0].1 < w[1].1)
        || ranked.iter().any(|(code, p)| !(0.0..=1.0).contains(p)
            || !(2..=3).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_lowercase())
            || !codes.insert(code))
        || first == "und"
    {
        return Err(invalid());
    }
    Ok(first.clone())
}

fn detect_reference(_repo: &Path, root: &Path, audio: &Path) -> Result<Vec<(String, f32)>, String> {
    let plan = crate::engines::asr::HelperPlan::new(root, "langid", &dub_asr::tcpp::LANGID)?;
    if !plan.missing()?.is_empty() {
        return Err(t!("voice-reference-language-needed"));
    }
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let wav = work.path().join("ref16k.wav");
    crate::audio::media::to_16k_mono(audio, &wav)?;
    let pcm = language_samples(&wav)?.ok_or_else(|| t!("voice-reference-language-needed"))?;
    crate::jobs::check_cancelled()?;
    Ok(plan.detect(&pcm, &[])?.ranked)
}

pub(crate) fn transcribe_reference(
    repo: &Path, root: &Path, audio: &Path, lang: &str, name: &str, requested: Option<&str>,
) -> Result<(Heard, Value), String> {
    crate::jobs::check_cancelled()?;
    crate::engines::tts_host::make_room(root);
    reference_with(&ReferenceCatalog::local(repo, root), lang, name, requested,
        || detect_reference(repo, root, audio), |c, language| run(c, audio, language))
}

fn reference_with(
    catalog: &ReferenceCatalog<'_>, lang: &str, name: &str, requested: Option<&str>,
    detect: impl FnOnce() -> Result<Vec<(String, f32)>, String>,
    recognize: impl FnOnce(&AsrChoice, &str) -> Result<Heard, String>,
) -> Result<(Heard, Value), String> {
    crate::jobs::check_cancelled()?;
    if requested.is_some_and(|id| !REFERENCE_MODELS.iter().any(|m| m.0 == id)) {
        return Err(t!("voice-reference-asr-invalid"));
    }
    let mut lang = reference_language(lang);
    if lang.is_empty() {
        lang = confident_language(&detect()?)?;
    }
    let spec = catalog.choices(&lang, requested).into_iter().next()
        .filter(|c| catalog.available(c)).ok_or_else(|| match requested {
            Some(id) => t!("voice-reference-asr-override", engine = id.to_string(), lang = lang.clone()),
            None => t!("voice-reference-asr-missing", name = name.to_string(), lang = lang.clone()),
        })?;
    crate::jobs::check_cancelled()?;
    let heard = recognize(&spec, &lang)?;
    crate::jobs::check_cancelled()?;
    Ok((heard, json!({"id":reference_id(&spec),"label":(catalog.label)(&spec),"language":lang})))
}

pub(crate) struct CheckModel(AsrChoice, Value);

impl CheckModel {
    pub(crate) fn selected(repo: &Path, root: &Path) -> Result<Self, String> {
        let selection = models::try_load_selection(root).map_err(|e| format!("active.json: {e}"))?;
        let slot = |key: &str| selection.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let engine = slot("asr_engine").unwrap_or("");
        let devices = json!([selection["device_selection"]["asr_backend"], selection["device_selection"]["langid_backend"]]);
        // resolve_asr_choice substitutes Parakeet for an uninstalled Whisper.
        if engine == "whisper" {
            return Ok(Self(AsrChoice::CrisperWhisper {
                repo_root: repo.into(), models_root: root.into(),
                choice: models::server_choice(root, "asr_backend"), build: models::helper_build(root, "langid"),
            }, devices));
        }
        let model = crate::engines::tcpp_asr::chosen(engine, slot("asr"))
            .ok_or_else(|| t!("listen-gguf-missing", engine = engine.to_string()))?;
        let choice = models::resolve_asr_choice(repo, root, &selection);
        match &choice {
            AsrChoice::Server { model: actual, .. } | AsrChoice::Ggml { model: actual, .. } if actual.id == model.id => Ok(Self(choice, devices)),
            _ => Err(t!("listen-gguf-missing", engine = model.name)),
        }
    }

    pub(crate) fn supports(&self, lang: &str, required: bool) -> Result<bool, String> {
        if self.0.knows(lang) {
            return Ok(true);
        }
        if required {
            return Err(t!("listen-gguf-lang", engine = self.0.label(), lang = lang.to_string()));
        }
        Ok(false)
    }

    pub(crate) fn verify(&self, repo: &Path, root: &Path, installed: bool) -> Result<(), String> {
        let current = Self::selected(repo, root)?;
        let same = match (&self.0, &current.0) {
            (AsrChoice::Ggml { model, build, .. }, AsrChoice::Ggml { model: m, build: b, .. }) =>
                model.id == m.id && model.file == m.file && build == b,
            (AsrChoice::Server { model, choice, build, .. }, AsrChoice::Server { model: m, choice: c, build: b, .. }) =>
                model.id == m.id && model.file == m.file && choice == c && build == b,
            (AsrChoice::CrisperWhisper { choice, build, .. }, AsrChoice::CrisperWhisper { choice: c, build: b, .. }) =>
                choice == c && build == b,
            _ => false,
        };
        if !same || self.1 != current.1 {
            return Err(format!("ASR changed: {} -> {}", self.0.label(), current.0.label()));
        }
        if installed {
            check_installed(root, &current.0)?;
        }
        Ok(())
    }

    pub(crate) fn transcribe(
        &self, _root: &Path, files: &[(PathBuf, String, String)], guard: &dyn Fn() -> Result<(), String>,
    ) -> Result<Vec<Result<Heard, String>>, String> {
        ordered(files, |lang, _| {
            self.supports(lang, true)?;
            Ok(self.0.clone())
        }, guard)
    }
}

/// The path-keyed API cannot represent two different requests for one file.
pub fn transcribe_many(
    repo_root: &Path,
    models_root: &Path,
    files: &[(PathBuf, String, String)],
) -> Result<HashMap<PathBuf, Result<Heard, String>>, String> {
    let mut paths = std::collections::HashSet::new();
    for (file, _, _) in files {
        if !paths.insert(file) {
            return Err(format!("{}: duplicate recognition request", file.display()));
        }
    }
    let answers = ordered(files, |lang, what| choice(repo_root, models_root, lang, what), &crate::jobs::check_cancelled)?;
    Ok(files.iter().map(|f| f.0.clone()).zip(answers).collect())
}

pub(crate) const BATCH_FILES: usize = 16;
pub(crate) const BATCH_SECONDS: u64 = 120;

fn ordered(
    files: &[(PathBuf, String, String)],
    select: impl Fn(&str, &str) -> Result<AsrChoice, String>, guard: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<Result<Heard, String>>, String> {
    let mut by_lang: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, (_, lang, _)) in files.iter().enumerate() {
        by_lang.entry(if lang.is_empty() { "auto" } else { lang }).or_default().push(index);
    }
    let mut out: Vec<_> = (0..files.len()).map(|_| None).collect();
    for (lang, group) in by_lang {
        guard()?;
        let choice = match select(lang, &files[group[0]].2) {
            Ok(c) => c,
            Err(e) => {
                for index in group {
                    out[index] = Some(Err(e.clone()));
                }
                continue;
            }
        };
        let plan = ServerPlan::for_choice(&choice);
        let mut engine = None;
        let limit = if matches!(choice, AsrChoice::Ggml { .. }) { BATCH_FILES } else { 1 };
        run_group(&group, &mut out, limit, guard,
            |index, wav| crate::audio::media::to_16k_mono(&files[index].0, wav),
            |wavs| {
                let engine = engine.get_or_insert_with(|| {
                    planned_engine(&choice, None, plan.clone()?, lang)
                }).as_mut().map_err(|e| e.clone())?;
                guard()?;
                if !matches!(choice, AsrChoice::Ggml { .. }) {
                    return Ok(wavs.iter().map(|wav| engine.transcribe(wav, lang)
                        .map_err(|e| e.localize()).map(heard_segments)).collect());
                }
                let words = engine.transcribe_many_words(wavs, lang);
                Ok(words.into_iter().map(|answer| answer.map_err(|e| e.localize()).map(|words| Heard {
                    text: dub_asr::join_text(words.iter().map(|w| w.word.as_str())),
                    words: words.into_iter().map(|w| Word { word: w.word, start: w.start, end: w.end }).collect(),
                })).collect())
            },
        )?;
    }
    out.into_iter().enumerate().map(|(i, result)| result.ok_or_else(|| format!("missing ASR result {i}"))).collect()
}

fn run_group(
    group: &[usize], out: &mut [Option<Result<Heard, String>>], limit: usize,
    guard: &dyn Fn() -> Result<(), String>,
    convert: impl Fn(usize, &Path) -> Result<(), String>,
    mut recognize: impl FnMut(&[PathBuf]) -> Result<Vec<Result<Heard, String>>, String>,
) -> Result<(), String> {
    let mut indices = group.iter().copied().peekable();
    while indices.peek().is_some() {
        guard()?;
        let work = tempfile::Builder::new().prefix("asr-many-").tempdir().map_err(|e| e.to_string())?;
        let mut bytes = 0;
        let mut wavs = Vec::new();
        let mut ready = Vec::new();
        for index in indices.by_ref().take(limit) {
            guard()?;
            let wav = work.path().join(format!("{index}.wav"));
            if let Err(e) = convert(index, &wav) {
                out[index] = Some(Err(e));
                continue;
            }
            match wav.metadata() {
                Ok(meta) if meta.len() > 0 => bytes += meta.len(),
                Ok(_) => {
                    out[index] = Some(Err(format!("{}: empty ASR audio", wav.display())));
                    continue;
                }
                Err(e) => {
                    out[index] = Some(Err(format!("{}: {e}", wav.display())));
                    continue;
                }
            }
            wavs.push(wav);
            ready.push(index);
            if bytes >= BATCH_SECONDS * 16_000 * 2 {
                break;
            }
        }
        guard()?;
        if ready.is_empty() {
            continue;
        }
        let answers = recognize(&wavs);
        guard()?;
        let error = match answers {
            Ok(results) if results.len() == ready.len() => {
                for (index, result) in ready.into_iter().zip(results) {
                    out[index] = Some(result);
                }
                continue;
            }
            Ok(results) => format!("ASR: expected {} results, got {}", ready.len(), results.len()),
            Err(e) => e,
        };
        for index in ready {
            out[index] = Some(Err(error.clone()));
        }
    }
    Ok(())
}

pub fn transcribe(repo_root: &Path, models_root: &Path, audio: &Path, lang: &str, what: &str) -> Result<Heard, String> {
    let choice = choice(repo_root, models_root, lang, what)?;
    run(&choice, audio, if lang == "auto" { "" } else { lang })
}

/// The recogniser for `lang`: the one chosen in the settings, Whisper for a language it does not know.
pub fn choice(repo_root: &Path, models_root: &Path, lang: &str, what: &str) -> Result<crate::engines::models::AsrChoice, String> {
    choice_of(repo_root, models_root, lang, what, "")
}

fn tinyasr_requested(selection: &Value, engine: &str) -> bool {
    if !engine.is_empty() {
        return engine == "tinyasr";
    }
    selection["asr_engine"].as_str().map(str::trim) == Some("tinyasr")
}

fn tinyasr_options(lang: &str) -> (String, Vec<String>) {
    let mut language = reference_language(lang);
    if (lang.is_empty() || lang == "auto") && crate::i18n::reported() {
        language = crate::i18n::language().language.to_string();
    }
    let units = super::component_sessions::tinyasr::PACKS.iter()
        .filter(|(_, file, _)| file.strip_suffix(".tzf.gz")
            .is_some_and(|group| group.split('-').any(|code| code == language)))
        .map(|(unit, _, _)| (*unit).to_owned())
        .collect();
    (language, units)
}

// No approved CPU release or AsrChoice adapter: never let the generic resolver
// reinterpret a TinyASR request as a request for the default GGUF model.
fn tinyasr_unavailable(lang: &str) -> String {
    let (language, units) = tinyasr_options(lang);
    if language.is_empty() {
        return t!("voice-reference-language-needed");
    }
    let engine = if units.is_empty() { "TinyASR".to_owned() } else { units.join(" / ") };
    t!("voice-reference-asr-override", engine = engine, lang = language)
}

/// The recogniser for `lang` with `engine` (parakeet, nemotron, whisper) in place of the settings' one; empty
/// keeps it. A recogniser that was asked for but is not downloaded, or does not know the language, is an error, not
/// another recogniser; only Parakeet, the default, gives way to Whisper for a language it lacks.
pub fn choice_of(repo_root: &Path, models_root: &Path, lang: &str, what: &str, engine: &str) -> Result<crate::engines::models::AsrChoice, String> {
    let mut sel = crate::engines::models::load_selection(models_root);
    if tinyasr_requested(&sel, engine) {
        return Err(tinyasr_unavailable(lang));
    }
    if !engine.is_empty() {
        if let Some(obj) = sel.as_object_mut() {
            obj.insert("asr_engine".into(), json!(engine));
        }
    }
    let asked = sel.get("asr_engine").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
    let choice = crate::engines::models::resolve_asr_choice(repo_root, models_root, &sel);
    if asked == "whisper" && !matches!(choice, crate::engines::models::AsrChoice::CrisperWhisper { .. }) {
        return Err(t!("listen-whisper-missing"));
    }
    let lang = if lang.is_empty() || lang == "auto" { "" } else { lang };
    if !choice.knows(lang) {
        if !matches!(asked.as_str(), "" | "parakeet") {
            let name = match &choice {
                crate::engines::models::AsrChoice::Ggml { model, .. } | crate::engines::models::AsrChoice::Server { model, .. } => model.name,
                crate::engines::models::AsrChoice::CrisperWhisper { .. } => "CrisperWhisper",
            };
            return Err(t!("listen-gguf-lang", engine = name, lang = lang.to_string()));
        }
        if let Some(obj) = sel.as_object_mut() {
            obj.insert("asr_engine".into(), json!("whisper"));
        }
        let whisper = crate::engines::models::resolve_asr_choice(repo_root, models_root, &sel);
        if !matches!(whisper, crate::engines::models::AsrChoice::CrisperWhisper { .. }) {
            return Err(t!("voice-lang-needs-whisper", name = what.to_string(), lang = lang.to_string()));
        }
        return Ok(whisper);
    }
    check_installed(models_root, &choice)?;
    Ok(choice)
}

fn check_installed(models_root: &Path, choice: &AsrChoice) -> Result<(), String> {
    match choice {
        AsrChoice::CrisperWhisper { .. } if !crate::engines::acpp::crisperwhisper_installed(models_root) => {
            return Err(t!("listen-whisper-missing"));
        }
        crate::engines::models::AsrChoice::Ggml { build, model, .. } if !crate::engines::tcpp_asr::installed(models_root, *build, model) => {
            return Err(t!("listen-gguf-missing", engine = model.name));
        }
        crate::engines::models::AsrChoice::Server { model, .. } if !dub_asr::tcpp::model_path(models_root, model).is_file() => {
            return Err(t!("listen-gguf-missing", engine = model.name));
        }
        _ => {}
    }
    Ok(())
}

/// What the recogniser `engine` (parakeet, nemotron, whisper; empty: the settings' one) needs and this computer does
/// not have yet: its model and its engine, with their CUDA libraries when recognition runs on the card.
pub fn missing_parts(repo_root: &Path, models_root: &Path, engine: &str) -> Vec<String> {
    missing_for_selection(repo_root, models_root, engine, models::load_selection(models_root))
}

fn missing_for_selection(repo_root: &Path, models_root: &Path, engine: &str, mut sel: Value) -> Vec<String> {
    if tinyasr_requested(&sel, engine) {
        let (_, units) = tinyasr_options("auto");
        return if units.is_empty() { vec![super::component_sessions::tinyasr::ENGINE.into()] } else { units };
    }
    if !engine.is_empty() {
        if let Some(obj) = sel.as_object_mut() {
            obj.insert("asr_engine".into(), json!(engine));
        }
    }
    let mut ids: Vec<String> = Vec::new();
    if sel.get("asr_engine").and_then(serde_json::Value::as_str) == Some("whisper") {
        if !crate::engines::acpp::crisperwhisper_installed(models_root) {
            ids.push("crisperwhisper-turbo".to_string());
        }
        ids.push("langid".to_string());
        for stage in ["langid_backend", "asr_backend"] {
            if let Ok(build) = crate::engines::acpp::build_for(models::backend(&sel, stage)) {
                ids.push(crate::engines::acpp::component(build).to_string());
                ids.extend(crate::engines::acpp::runtime_component(build).map(str::to_string));
            }
        }
    } else {
        match crate::engines::models::resolve_asr_choice(repo_root, models_root, &sel) {
            crate::engines::models::AsrChoice::Ggml { build, model, .. } => {
                ids.extend([build.dir().to_string(), model.component.to_string()]);
                if matches!(build, crate::engines::tcpp_asr::Build::Cuda) {
                    ids.push("cuda-runtime".to_string());
                }
            }
            // the model, the server build of the recognition device and its CUDA runtime
            crate::engines::models::AsrChoice::Server { model, choice, .. } => {
                ids.push(model.component.to_string());
                if dub_asr::tcpp::told_the_language(model) {
                    ids.push("langid".into());
                    if let Ok(build) = crate::engines::acpp::build_for(models::backend(&sel, "langid_backend")) {
                        ids.push(crate::engines::acpp::component(build).into());
                        ids.extend(crate::engines::acpp::runtime_component(build).map(str::to_string));
                    }
                }
                if let Ok(build) = crate::engines::acpp::build_for(choice) {
                    ids.push(crate::engines::acpp::component(build).to_string());
                    ids.extend(crate::engines::acpp::runtime_component(build).map(str::to_string));
                }
            }
            crate::engines::models::AsrChoice::CrisperWhisper { .. } => {}
        }
    }
    let manifest = crate::setup::manifest();
    let mut ids = super::engine_setup::migration_ids(&ids);
    ids.retain(|id| {
        manifest
            .iter()
            .find(|c| c.id == id.as_str())
            .is_some_and(|c| !crate::setup::status_at(repo_root, models_root, c).installed)
    });
    ids
}

/// Downloads in the running job what the recogniser `engine` lacks (see `missing_parts`).
pub fn ensure(repo_root: &Path, models_root: &Path, engine: &str, progress: &crate::setup::ProgressCb) -> Result<(), String> {
    let selection = models::try_load_selection(models_root).map_err(|error| format!("active.json: {error}"))?;
    if tinyasr_requested(&selection, engine) {
        return Err(tinyasr_unavailable("auto"));
    }
    let ids = missing_for_selection(repo_root, models_root, engine, selection);
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    super::engine_setup::ensure_components(repo_root, &ids, progress)
}

/// Whisper when `transcribe` runs Parakeet or Nemotron, Parakeet when it runs Whisper, if that one is on this computer
/// and knows the language: a second opinion on a take its sound made suspect (Game Dub's checks heard a repeat one of
/// them missed). `None` when there is no such model.
pub fn second_opinion(repo_root: &Path, models_root: &Path, audio: &Path, lang: &str) -> Result<Option<Heard>, String> {
    let mut sel = crate::engines::models::load_selection(models_root);
    let first = crate::engines::models::resolve_asr_choice(repo_root, models_root, &sel);
    let lang = if lang.is_empty() || lang == "auto" { "" } else { lang };
    let first_whisper = matches!(first, crate::engines::models::AsrChoice::CrisperWhisper { .. });
    if let Some(obj) = sel.as_object_mut() {
        obj.insert("asr_engine".into(), json!(if first_whisper { "parakeet" } else { "whisper" }));
    }
    let second = crate::engines::models::resolve_asr_choice(repo_root, models_root, &sel);
    if matches!(second, crate::engines::models::AsrChoice::CrisperWhisper { .. }) == first_whisper || !second.knows(lang) {
        return Ok(None);
    }
    run(&second, audio, lang).map(Some)
}

/// Below this share of the probability in a model's own languages the recording is taken to be in another language.
/// VoxLingua107 mixes close languages (Russian FLEURS clips came out Belarusian 0.60 / Russian 0.40), so a share this
/// size still means the model's language; Chinese gives its share near zero.
const OWN_LANGUAGES_MIN: f32 = 0.1;

/// The language of 16 kHz mono speech by VoxLingua107 (its first 30 s), for a model that knows `known` (its own
/// languages): `hint` (a language the speech is expected in; empty or «auto» — none) when the detector holds it likely
/// too (`hinted_language`); else its likeliest own language while those hold a noticeable share, else
/// `routed_language` of all the candidates, so «auto» never routes a recording to a model that cannot read it (a
/// Chinese reference recognised by Parakeet, which does not know it, came back empty and was refused as silent) nor
/// Russian heard as Belarusian away from it. None for a clip too short to hear. Needs the langid helper and the tcpp
/// build on disk.
pub(crate) fn spoken_language(models_root: &Path, wav: &Path, known: &[&str], hint: &str) -> Result<Option<String>, String> {
    let Some(pcm) = language_samples(wav)? else { return Ok(None) };
    let pcm = pcm.as_slice();
    let plan = crate::engines::asr::HelperPlan::new(models_root, "langid", &dub_asr::tcpp::LANGID)?;
    let all = plan.detect(pcm, &[])?;
    if !hint.is_empty() && hint != "auto" {
        if let Some(lang) = hinted_language(&all.ranked, hint) { return Ok(Some(lang)); }
    }
    let mass = all.ranked.iter().filter(|(code,_)| known.contains(&code.as_str())).map(|(_,p)| *p).sum::<f32>();
    if mass >= OWN_LANGUAGES_MIN {
        return Ok(all.ranked.iter().find(|(code,_)| known.contains(&code.as_str())).map(|(code,_)| code.clone()));
    }
    Ok(routed_language(&all.ranked, known))
}

fn language_samples(wav: &Path) -> Result<Option<Vec<f32>>, String> {
    let (pcm, _) = crate::audio::wavio::read_mono_f32_head(wav, 30 * 16_000)?;
    Ok((pcm.len() >= dub_asr::tcpp::LANGID_MIN_SAMPLES).then_some(pcm))
}

/// `hint` when the detector holds it likely: it, or a close language it is taken for (`CLOSE`), is among the likeliest
/// `KNOWN_AMONG` candidates. None otherwise: an English voice in a Russian project is recognised in English.
fn hinted_language(ranked: &[(String, f32)], hint: &str) -> Option<String> {
    ranked
        .iter()
        .take(KNOWN_AMONG)
        .any(|(code, _)| code == hint || CLOSE.iter().any(|(from, to)| from == code && *to == hint))
        .then(|| hint.to_string())
}

/// How many of the likeliest candidates are looked through for a language the model knows: VoxLingua107 puts a close
/// language first and the right one just after it (Russian clips came out Belarusian 0.60 / Russian 0.40), while
/// speech of a language far from all of the model's (Chinese, Georgian) has none of them this high.
const KNOWN_AMONG: usize = 3;

/// Languages VoxLingua107 takes for a close one: speech it names so is read in the other, when the model knows it.
const CLOSE: &[(&str, &str)] = &[("be", "ru"), ("uk", "ru"), ("bs", "hr"), ("sr", "hr")];

/// From language candidates ranked by likelihood, the language a model knowing `known` reads the speech in: the first
/// of the likeliest `KNOWN_AMONG` it knows, itself or as the close language it is taken for; when none of them is, the
/// likeliest a recogniser here can read (`recognisable_language`), for CrisperWhisper or a refusal by name.
fn routed_language(ranked: &[(String, f32)], known: &[&str]) -> Option<String> {
    let knows = |code: &str| known.contains(&code);
    ranked
        .iter()
        .take(KNOWN_AMONG)
        .find_map(|(code, _)| {
            if knows(code) {
                return Some(code.clone());
            }
            CLOSE.iter().find(|(from, to)| from == code && knows(to)).map(|(_, to)| to.to_string())
        })
        .or_else(|| recognisable_language(ranked))
}

/// From language candidates ranked by likelihood, the likeliest one a recogniser here can read (CrisperWhisper's
/// languages); the likeliest overall when none of them can, so a recording in a language no recogniser knows is still
/// named and refused by name rather than mis-sent.
fn recognisable_language(ranked: &[(String, f32)]) -> Option<String> {
    ranked
        .iter()
        .find(|(code, _)| acpp_server::language::whisper_code(code).is_ok())
        .or_else(|| ranked.first())
        .map(|(code, _)| code.clone())
}

fn run(choice: &crate::engines::models::AsrChoice, audio: &Path, lang: &str) -> Result<Heard, String> {
    let plan = ServerPlan::for_choice(choice)?;
    let work = tempfile::Builder::new().prefix("asr-").tempdir().map_err(|e| e.to_string())?;
    let wav = work.path().join("in-16k.wav");
    crate::audio::media::to_16k_mono(audio, &wav)?;
    let mut asr = planned_engine(choice, None, plan, lang)?;
    let segments = asr.transcribe(&wav, if lang.is_empty() { "auto" } else { lang }).map_err(|e| e.localize())?;
    Ok(heard_segments(segments))
}

fn heard_segments(segments: Vec<dub_asr::Segment>) -> Heard {
    let text = dub_asr::join_text(segments.iter().map(|s| s.text.as_str()));
    let words = segments.iter().flat_map(|s| s.words.iter()).map(|w| Word { word: w.word.clone(), start: w.start, end: w.end }).collect();
    Heard { text, words }
}

#[cfg(test)]
mod tests;
