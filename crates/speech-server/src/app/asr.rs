//! Распознавание файла выбранным ASR. Только прежний Parakeet может передать незнакомый язык Whisper.
//! Общее для текста рефа голоса и проверки озвучки.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::app::localize::Localize;
use crate::engines::models::{self, AsrChoice};
use crate::engines::{acpp, recognition};
use crate::engines::asr::{planned_engine, HelperPlan, ServerPlan};
use acpp_server::recognition::{LANGID, LANGID_MIN_SAMPLES};
use crate::voices::ref_pick::Word;

pub struct Heard {
    pub text: String,
    pub words: Vec<Word>,
}

const REFERENCE_MODELS: &[(&str, &str, &str)] = &[
    ("tinyasr", "tinyasr", ""),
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
        AsrChoice::TinyAsr(_) => "tinyasr",
        AsrChoice::Server { model, .. } => model.id,
        AsrChoice::CrisperWhisper { .. } => "crisperwhisper-turbo",
    }
}

fn component_ready(repo: &Path, manifest: &[crate::setup::Component], id: &str) -> bool {
    manifest.iter().find(|c| c.id == id).is_some_and(|c| crate::setup::component_status(repo, c).installed)
}

fn server_ready(exe: &Path, external: bool, managed_ready: impl FnOnce() -> bool) -> bool {
    exe.is_file() && if external { exe.components().count() > 1 } else { managed_ready() }
}

fn server_weights_ready(
    repo: &Path, root: &Path, manifest: &[crate::setup::Component], spec: &AsrChoice, external_whisper: Option<&Path>,
) -> bool {
    let installed = |id: &str| manifest.iter().find(|c| c.id == id)
        .is_some_and(|c| crate::setup::status_at(repo, root, c).installed);
    match spec {
        AsrChoice::TinyAsr(tiny) => tiny.confirm().is_ok(),
        AsrChoice::Server { model, .. } => installed(model.component),
        AsrChoice::CrisperWhisper { .. } => {
            let id = reference_id(spec);
            let Some(dir) = external_whisper else { return installed(id) };
            // The read-only override is not under setup's models root. Check the
            // same pinned files in the directory that audio.cpp will actually open.
            let prefix = Path::new("models").join(crate::engines::acpp::CRISPERWHISPER_DIR);
            manifest.iter().find(|c| c.id == id).is_some_and(|c| !c.files.is_empty() && c.files.iter().all(|file| {
                Path::new(file.dest_rel).strip_prefix(&prefix).is_ok_and(|rel| {
                    dir.join(rel).metadata().is_ok_and(|m| m.is_file() && m.len() == file.size)
                })
            }))
        }
    }
}

fn reference_installed(repo: &Path, root: &Path, spec: &AsrChoice) -> bool {
    check_installed(repo, root, spec, false).is_ok()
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
        let base = reference_language(lang);
        let mut selection = models::load_selection(self.root);
        let preferred = if tinyasr_requested(&selection, "") { "tinyasr" }
            else { reference_id(&(self.resolve)(self.repo, self.root, &selection)) };
        let mut choices = Vec::new();
        for &(id, engine, variant) in REFERENCE_MODELS {
            if requested.is_some_and(|r| r != id) {
                continue;
            }
            if id == "tinyasr" {
                if let Ok(spec) = tiny_choice(self.repo, self.root, &selection, lang) {
                    if self.available(&spec) { choices.push(spec); }
                }
                continue;
            }
            selection["asr_engine"] = json!(engine);
            selection["asr"] = json!(variant);
            let spec = (self.resolve)(self.repo, self.root, &selection);
            // The general resolver can substitute Parakeet for a missing Whisper.
            if reference_id(&spec) == id && spec.knows(&base) && self.available(&spec) {
                choices.push(spec);
            }
        }
        choices.sort_by_key(|c| reference_id(c) != preferred);
        choices
    }

    // Only a default inferred from an empty profile may use a different installed model.
    fn automatic_file(&self, selection: &Value, engine: &str, lang: &str) -> Option<AsrChoice> {
        if !engine.is_empty() || selection.get("asr_engine").is_some()
            || selection.get("tinyasr_pack").is_some() || !tinyasr_default(selection, true)
            || reference_language(lang).is_empty() {
            return None;
        }
        self.choices(lang, None).into_iter().next()
    }

    fn options(&self, lang: &str) -> Value {
        let base = reference_language(lang);
        if base.is_empty() {
            return json!({"language":null,"models":[],"preferred":null});
        }
        let choices = self.choices(lang, None);
        let lang = match choices.first() {
            Some(AsrChoice::TinyAsr(tiny)) => tiny.language(),
            _ => &base,
        };
        let models: Vec<_> = choices.iter().map(|c| json!({"id":reference_id(c),"label":(self.label)(c)})).collect();
        json!({"language":lang,"models":models,"preferred":choices.first().map(reference_id)})
    }
}

pub(crate) fn automatic_file_choice(repo: &Path, root: &Path, selection: &Value, engine: &str, lang: &str) -> Option<AsrChoice> {
    ReferenceCatalog::local(repo, root).automatic_file(selection, engine, lang)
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

fn detect_reference(repo: &Path, root: &Path, audio: &Path) -> Result<Vec<(String, f32)>, String> {
    let plan = HelperPlan::new(root, "langid", &LANGID)?;
    let mut missing = plan.missing()?;
    missing_server(repo, &crate::setup::manifest(), models::server_choice(root, "langid_backend"), &mut missing)?;
    if !missing.is_empty() {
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
    catalog: &ReferenceCatalog<'_>, raw_lang: &str, name: &str, requested: Option<&str>,
    detect: impl FnOnce() -> Result<Vec<(String, f32)>, String>,
    recognize: impl FnOnce(&AsrChoice, &str) -> Result<Heard, String>,
) -> Result<(Heard, Value), String> {
    crate::jobs::check_cancelled()?;
    if requested.is_some_and(|id| !REFERENCE_MODELS.iter().any(|m| m.0 == id)) {
        return Err(t!("voice-reference-asr-invalid"));
    }
    let base = reference_language(raw_lang);
    let lang = if base.is_empty() { confident_language(&detect()?)? } else { raw_lang.trim().to_owned() };
    let requested = requested.or_else(|| {
        let selection = models::load_selection(catalog.root);
        // An offered default ranks installed candidates; only a saved choice pins TinyASR.
        let pack_selected = selection["tinyasr_pack"].as_str().is_some_and(|pack| {
            tinyasr_options(&lang).1.iter().any(|unit| unit == pack)
        });
        tinyasr_default(&selection, pack_selected).then_some("tinyasr")
    });
    let spec = catalog.choices(&lang, requested).into_iter().next()
        .filter(|c| catalog.available(c)).ok_or_else(|| match requested {
            Some(id) => t!("voice-reference-asr-override", engine = id.to_string(), lang = lang.clone()),
            None => t!("voice-reference-asr-missing", name = name.to_string(), lang = lang.clone()),
        })?;
    crate::jobs::check_cancelled()?;
    let lang = match &spec {
        AsrChoice::TinyAsr(tiny) => tiny.language().to_owned(),
        _ => reference_language(&lang),
    };
    let heard = recognize(&spec, &lang)?;
    crate::jobs::check_cancelled()?;
    Ok((heard, json!({"id":reference_id(&spec),"label":(catalog.label)(&spec),"language":lang})))
}

fn validate_backends(selection: &Value) -> Result<(), String> {
    for key in ["asr_backend", "langid_backend"] {
        if selection.get(key).is_some_and(|v| !v.as_str().is_some_and(|s| models::is_selection_value(key, s))) {
            return Err(format!("{key}: invalid_backend"));
        }
    }
    Ok(())
}

pub(crate) struct CheckModel(AsrChoice, Value);

impl CheckModel {
    pub(crate) fn selected(repo: &Path, root: &Path) -> Result<Self, String> {
        let selection = models::try_load_selection(root).map_err(|e| format!("active.json: {e}"))?;
        Self::from_selection(repo, root, selection)
    }

    fn from_selection(repo: &Path, root: &Path, selection: Value) -> Result<Self, String> {
        if tinyasr_requested(&selection, "") {
            return Ok(Self(tiny_choice(repo, root, &selection, "auto")?, selection["tinyasr_pack"].clone()));
        }
        validate_backends(&selection)?;
        let slot = |key: &str| selection.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let engine = slot("asr_engine").unwrap_or("");
        let devices = json!([selection["device_selection"]["asr_backend"], selection["device_selection"]["langid_backend"]]);
        // resolve_asr_choice substitutes Parakeet for an uninstalled Whisper.
        if engine == "whisper" {
            return Ok(Self(AsrChoice::CrisperWhisper {
                repo_root: repo.into(), models_root: root.into(),
                choice: models::backend(&selection, "asr_backend"),
                langid_choice: models::backend(&selection, "langid_backend"),
            }, devices));
        }
        let model = recognition::chosen(engine, slot("asr"))
            .ok_or_else(|| t!("listen-gguf-missing", engine = engine.to_string()))?;
        let choice = models::resolve_asr_choice(repo, root, &selection);
        match &choice {
            AsrChoice::Server { model: actual, .. } if actual.id == model.id => Ok(Self(choice, devices)),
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
            (AsrChoice::TinyAsr(a), AsrChoice::TinyAsr(b)) =>
                a.generation() == b.generation() && a.language() == b.language(),
            (AsrChoice::Server { model, choice, langid_choice, .. },
             AsrChoice::Server { model: m, choice: c, langid_choice: l, .. }) =>
                model.id == m.id && model.file == m.file && choice == c && langid_choice == l,
            (AsrChoice::CrisperWhisper { choice, langid_choice, .. },
             AsrChoice::CrisperWhisper { choice: c, langid_choice: l, .. }) =>
                choice == c && langid_choice == l,
            _ => false,
        };
        if !same || self.1 != current.1 {
            return Err(format!("ASR changed: {} -> {}", self.0.label(), current.0.label()));
        }
        if installed {
            check_installed(repo, root, &current.0, true)?;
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
        run_group(&group, &mut out, 1, guard,
            |index, wav| crate::audio::media::to_16k_mono(&files[index].0, wav),
            |wavs| {
                let engine = engine.get_or_insert_with(|| {
                    planned_engine(&choice, None, plan.clone()?, lang)
                }).as_mut().map_err(|e| e.clone())?;
                guard()?;
                Ok(wavs.iter().map(|wav| engine.transcribe(wav, lang)
                    .map_err(|e| e.localize()).map(heard_segments)).collect())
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

pub(crate) fn tinyasr_requested(selection: &Value, engine: &str) -> bool {
    if !engine.is_empty() {
        return engine == "tinyasr";
    }
    tinyasr_default(selection, super::component_sessions::tinyasr::supported_host())
}

fn tinyasr_default(selection: &Value, supported: bool) -> bool {
    match selection.get("asr_engine") {
        Some(value) => value.as_str().is_some_and(|s| s.trim() == "tinyasr"),
        // Older profiles used the quantization key by itself. It is a real
        // pre-existing choice, not an invitation to switch engines.
        None => supported && selection.get("asr").is_none() && selection["or_asr_on"] != "1",
    }
}

fn tiny_choice(repo: &Path, root: &Path, selection: &Value, lang: &str) -> Result<AsrChoice, String> {
    choose_pack(repo, root, selection, lang)?.ok_or_else(|| tinyasr_unavailable(lang))
}

pub(super) fn choose_pack(repo: &Path, root: &Path, selection: &Value, lang: &str)
    -> Result<Option<AsrChoice>, String>
{
    use crate::engines::tinyasr;
    let (language, units) = tinyasr_options(lang);
    if units.is_empty() { return Ok(None); }
    let preferred = selection.get("tinyasr_pack").map(|v| v.as_str()
        .filter(|unit| models::is_selection_value("tinyasr_pack", unit)).ok_or("invalid_pack")).transpose()?;
    let snapshot = tinyasr::snapshot(repo, root)?;
    match tinyasr::Choice::resolve(&snapshot, language, &units, preferred) {
        Ok(choice) => Ok(choice.map(AsrChoice::TinyAsr)),
        Err(e) if e == "ambiguous_pack" => Ok(None),
        Err(e) => Err(format!("TinyASR: {e}")),
    }
}

pub(crate) fn tinyasr_language(raw: &str) -> Option<&'static str> {
    use super::component_sessions::tinyasr::{languages_for, PACKS};
    let tag = raw.replace('_', "-");
    PACKS.iter().flat_map(|(unit, _, _)| languages_for(unit).iter().copied())
        .find(|code| code.eq_ignore_ascii_case(&tag))
}

// Locale extensions start at a singleton, after any script and region.
fn without_locale_extensions(tag: &str) -> &str {
    let mut parts = tag.split(['-', '_']);
    let mut end = parts.next().unwrap_or_default().len();
    let mut extensions = false;
    let mut private = false;
    let mut needs_value = false;
    for part in parts {
        if part.is_empty() || (extensions && part.len() > 8) || !part.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return tag;
        }
        if !private && part.len() == 1 {
            if needs_value { return tag; }
            extensions = true;
            private = part.eq_ignore_ascii_case("x");
            needs_value = true;
        } else if extensions {
            needs_value = false;
        } else {
            end += 1 + part.len();
        }
    }
    if needs_value { tag } else { &tag[..end] }
}

pub(crate) fn tinyasr_options(lang: &str) -> (String, Vec<String>) {
    let tag = lang.trim();
    let language = if tag.is_empty() || tag.eq_ignore_ascii_case("auto") {
        if crate::i18n::reported() { crate::i18n::language().language.to_string() }
        else { String::new() }
    } else {
        let locale = without_locale_extensions(tag);
        let language = tinyasr_language(locale).or_else(|| {
            let (base, region) = locale.rsplit_once(['-', '_'])?;
            if (region.len() == 2 && region.bytes().all(|b| b.is_ascii_alphabetic()))
                || (region.len() == 3 && region.bytes().all(|b| b.is_ascii_digit()))
            {
                tinyasr_language(base)
            } else {
                None
            }
        });
        language.unwrap_or(tag).to_owned()
    };
    let units = super::component_sessions::tinyasr::PACKS.iter()
        .filter(|(unit, _, _)| super::component_sessions::tinyasr::languages_for(unit).contains(&language.as_str()))
        .map(|(unit, _, _)| (*unit).to_owned())
        .collect();
    (language, units)
}

// Report the compatible choices; no fallback to a GGUF recognizer.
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
    let mut sel = models::try_load_selection(models_root).map_err(|e| format!("active.json: {e}"))?;
    if tinyasr_requested(&sel, engine) {
        return tiny_choice(repo_root, models_root, &sel, lang);
    }
    if !engine.is_empty() {
        if let Some(obj) = sel.as_object_mut() {
            obj.insert("asr_engine".into(), json!(engine));
        }
    }
    let asked = sel["asr_engine"].as_str().unwrap_or_default().trim().to_string();
    let choice = CheckModel::from_selection(repo_root, models_root, sel.clone())?.0;
    let lang = if lang.is_empty() || lang == "auto" { "" } else { lang };
    if !choice.knows(lang) {
        if !matches!(asked.as_str(), "" | "parakeet") {
            let name = match &choice {
                AsrChoice::TinyAsr(_) => "TinyASR",
                AsrChoice::Server { model, .. } => model.name,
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
        if !whisper.knows(lang) {
            return Err(t!("listen-gguf-lang", engine = whisper.label(), lang = lang.to_string()));
        }
        check_installed(repo_root, models_root, &whisper, false)?;
        return Ok(whisper);
    }
    check_installed(repo_root, models_root, &choice, lang.is_empty())?;
    Ok(choice)
}

fn check_installed(repo: &Path, root: &Path, spec: &AsrChoice, auto: bool) -> Result<(), String> {
    let missing = missing_for_choice(repo, root, spec, auto)?;
    if missing.is_empty() {
        return Ok(());
    }
    Err(match spec {
        AsrChoice::TinyAsr(tiny) => tinyasr_unavailable(tiny.language()),
        AsrChoice::CrisperWhisper { .. } => t!("listen-whisper-missing"),
        AsrChoice::Server { model, .. } => t!("listen-gguf-missing", engine = model.name),
    })
}

fn missing_for_choice(repo: &Path, root: &Path, spec: &AsrChoice, auto: bool) -> Result<Vec<String>, String> {
    let (weights, backend, language, needs_language) = match spec {
        AsrChoice::TinyAsr(tiny) => return tiny.confirm().map(|_| Vec::new()),
        AsrChoice::Server { model, choice, langid_choice, .. } =>
            (model.component, *choice, *langid_choice, dub_asr::recognition::told_the_language(model)),
        AsrChoice::CrisperWhisper { choice, langid_choice, .. } =>
            (reference_id(spec), *choice, *langid_choice, true),
    };
    let plan = ServerPlan::for_choice(spec)?.ok_or("missing_contract")?;
    let manifest = crate::setup::manifest();
    let whisper = acpp::crisperwhisper_dir(root);
    let external = (whisper != root.join(acpp::CRISPERWHISPER_DIR)).then_some(whisper.as_path());
    let mut ids = Vec::new();
    let ready = match spec {
        AsrChoice::TinyAsr(tiny) => tiny.confirm().is_ok(),
        AsrChoice::Server { .. } => plan.weights_present()?,
        AsrChoice::CrisperWhisper { .. } => server_weights_ready(repo, root, &manifest, spec, external),
    };
    if !ready {
        if external.is_some() && matches!(spec, AsrChoice::CrisperWhisper { .. }) {
            return Err(t!("listen-whisper-missing"));
        }
        ids.push(weights.to_owned());
    }
    let current = models::try_load_selection(root).map_err(|e| format!("active.json: {e}"))?;
    validate_backends(&current)?;
    if models::backend(&current, "asr_backend") != backend || models::backend(&current, "langid_backend") != language {
        return Err("selection_changed".into());
    }
    if auto && needs_language {
        ids.extend(HelperPlan::new(root, "langid", &LANGID)?.missing()?);
    }
    let helper = (auto && needs_language && language != backend).then_some(language);
    for device in helper.into_iter().chain(std::iter::once(backend)) {
        missing_server(repo, &manifest, device, &mut ids)?;
    }
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    Ok(ids)
}

fn missing_server(repo: &Path, manifest: &[crate::setup::Component], device: &str, ids: &mut Vec<String>) -> Result<(), String> {
    let build = acpp::build_for(device)?;
    let program = acpp::program(repo, build)?;
    let component = acpp::component(build);
    if !server_ready(&program.path, program.external, || program.managed || component_ready(repo, manifest, component)) {
        if program.external || program.managed {
            return Err(format!("{}: invalid server path", program.path.display()));
        }
        ids.push(component.into());
    }
    if !program.external && !acpp::missing_beside(repo, build, &program.path).is_empty() {
        ids.push(acpp::runtime_component(build).unwrap_or(component).into());
    }
    Ok(())
}

/// What the recogniser `engine` (parakeet, nemotron, whisper; empty: the settings' one) needs and this computer does
/// not have yet: its model and its engine, with their CUDA libraries when recognition runs on the card.
pub fn missing_parts(repo_root: &Path, models_root: &Path, engine: &str) -> Vec<String> {
    let selection = models::try_load_selection(models_root).map_err(|e| format!("active.json: {e}"));
    // Missing packages are choices for the person, not permission for
    // ensure() to download every group containing the same language.
    if let Ok(sel) = &selection {
        if tinyasr_requested(sel, engine) {
            return if tiny_choice(repo_root, models_root, sel, "auto").is_ok() { Vec::new() }
                else { tinyasr_options("auto").1 };
        }
    }
    match selection.and_then(|sel| missing_for_selection(repo_root, models_root, engine, sel)) {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!("ASR: {error}");
            Vec::new()
        }
    }
}

fn missing_for_selection(repo_root: &Path, models_root: &Path, engine: &str, mut sel: Value) -> Result<Vec<String>, String> {
    if tinyasr_requested(&sel, engine) {
        return tiny_choice(repo_root, models_root, &sel, "auto").map(|_| Vec::new());
    }
    if !engine.is_empty() {
        sel["asr_engine"] = json!(engine);
    }
    let spec = CheckModel::from_selection(repo_root, models_root, sel)?.0;
    missing_for_choice(repo_root, models_root, &spec, true)
}

/// Downloads in the running job what the recogniser `engine` lacks (see `missing_parts`).
pub fn ensure(repo_root: &Path, models_root: &Path, engine: &str, progress: &crate::setup::ProgressCb) -> Result<(), String> {
    let selection = models::try_load_selection(models_root).map_err(|error| format!("active.json: {error}"))?;
    let ids = missing_for_selection(repo_root, models_root, engine, selection)?;
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    super::engine_setup::ensure_components(repo_root, &ids, progress)
}

/// Whisper when `transcribe` runs Parakeet or Nemotron, Parakeet when it runs Whisper, if that one is on this computer
/// and knows the language: a second opinion on a take its sound made suspect (Game Dub's checks heard a repeat one of
/// them missed). `None` when there is no such model.
pub fn second_opinion(repo_root: &Path, models_root: &Path, audio: &Path, lang: &str) -> Result<Option<Heard>, String> {
    let mut sel = models::try_load_selection(models_root).map_err(|e| format!("active.json: {e}"))?;
    let first = CheckModel::from_selection(repo_root, models_root, sel.clone())?.0;
    let lang = if lang.is_empty() || lang == "auto" { "" } else { lang };
    let first_whisper = matches!(first, crate::engines::models::AsrChoice::CrisperWhisper { .. });
    if let Some(obj) = sel.as_object_mut() {
        obj.insert("asr_engine".into(), json!(if first_whisper { "parakeet" } else { "whisper" }));
    }
    let second = crate::engines::models::resolve_asr_choice(repo_root, models_root, &sel);
    if matches!(second, crate::engines::models::AsrChoice::CrisperWhisper { .. }) == first_whisper || !second.knows(lang) {
        return Ok(None);
    }
    if !missing_for_choice(repo_root, models_root, &second, lang.is_empty())?.is_empty() {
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
/// Russian heard as Belarusian away from it. None for a clip too short to hear.
pub(crate) fn spoken_language(models_root: &Path, wav: &Path, known: &[&str], hint: &str) -> Result<Option<String>, String> {
    let Some(pcm) = language_samples(wav)? else { return Ok(None) };
    let pcm = pcm.as_slice();
    let plan = HelperPlan::new(models_root, "langid", &LANGID)?;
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
    Ok((pcm.len() >= LANGID_MIN_SAMPLES).then_some(pcm))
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

pub(crate) fn run(choice: &crate::engines::models::AsrChoice, audio: &Path, lang: &str) -> Result<Heard, String> {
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
