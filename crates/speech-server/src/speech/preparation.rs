use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use super::jobs::{self, SpeechPaths};
use super::project::SpeechProject;
#[cfg(test)]
use super::project as sp;
use crate::engines::stress as stress_engine;
use crate::text::{prep, pron_dict, stress};

pub(super) mod reading_map;

#[cfg(test)]
mod compatibility_tests;
#[cfg(test)]
mod voice_tag_tests;

pub(super) struct Opts<'a> {
    pub lang: &'a str,
    pub voice: Option<&'a str>,
    pub engine: &'a str,
    pub entries: &'a [pron_dict::Entry],
    pub normalize: bool,
    pub normalize_off: &'a [String],
    pub stress: bool,
    pub models_root: &'a Path,
}

impl<'a> Opts<'a> {
    /// Ядро подготовки без путей: то же, что зовёт `speech_engines::prepare`.
    fn core(&self) -> speech_engines::prepare::Opts<'a> {
        speech_engines::prepare::Opts {
            lang: self.lang,
            voice: self.voice,
            engine: self.engine,
            entries: self.entries,
            normalize: self.normalize,
            normalize_off: self.normalize_off,
            stress: self.stress && self.engine != speech_engines::catalog::MAT3,
        }
    }

    pub(super) fn rules(&self) -> prep::Opts<'a> {
        self.core().rules()
    }

    pub(super) fn uses_stress_model(&self, text: &str) -> bool {
        self.core().stress && crate::engines::get(self.engine).is_some_and(|e| {
            e.reads.stress || e.reads.yo
        }) && prep::block_lang(text, self.lang) == "ru"
    }
}

pub(super) fn opts<'a>(
    p: &'a SpeechPaths,
    project: &'a SpeechProject,
    lang: &'a str,
    engine: &'a str,
    voice: Option<&'a str>,
    entries: &'a [pron_dict::Entry],
    stress: bool,
) -> Opts<'a> {
    Opts {
        lang,
        voice,
        engine,
        entries,
        normalize: project.settings.normalize,
        normalize_off: &project.settings.normalize_off,
        stress,
        models_root: &p.models_root,
    }
}

pub(super) fn prepare(text: &str, o: &Opts) -> Result<prep::Prepared, String> {
    prepare_with(text, o, |text| stress_engine::shared(o.models_root)?.annotate(text))
}

pub(super) fn mat3_text(text: &str) -> (String, crate::text::adapter::Ignored) {
    let (marked, ignored) = crate::text::adapter::for_plain(text, "ru", true, &[]);
    let mut output = String::new();
    let mut chars = marked.chars().peekable();
    while let Some(ch) = chars.next() {
        if chars.next_if_eq(&'\u{301}').is_some() { output.push('+'); }
        output.push(ch);
    }
    (output, ignored)
}

fn prepare_with(text: &str, o: &Opts, annotate: impl FnOnce(&str) -> Result<stress::Stressed, String>) -> Result<prep::Prepared, String> {
    let mut prepared = speech_engines::prepare::prepare(text, &o.core(), annotate)?;
    if o.engine == speech_engines::catalog::MAT3 {
        if !stress::is_russian(text, o.lang) { return Err("unsupported_language".into()); }
        (prepared.engine_text, prepared.ignored) = mat3_text(&prepared.text);
    }
    Ok(prepared)
}

pub(super) fn fingerprint(text: &str, o: &Opts) -> String {
    let model = o.uses_stress_model(text).then(|| stress_engine::model_tag(o.models_root));
    fingerprint_compiled(text, o, model.as_deref(), &pron_dict::compiled(o.entries))
}

pub(super) fn fingerprint_compiled(text: &str, o: &Opts, model: Option<&str>, compiled: &pron_dict::Compiled) -> String {
    let rules = o.rules();
    let model = model.filter(|tag| {
        // A yo-only engine did not previously key on the V1 stress model.
        // Preserve that identity unless the overlay or V2 can affect speech.
        if crate::engines::get(o.engine).is_some_and(|e| !e.reads.stress && e.reads.yo) {
            return tag.contains(':') && prep::prepare_compiled(text, &rules, compiled)
                .prepared.text.contains(['е', 'Е']);
        }
        true
    });
    prep::fingerprint_compiled(text, &rules, model, compiled)
}

pub(crate) struct PrepareText {
    pub text: String,
    pub pid: Option<String>,
    pub block: Option<String>,
    pub lang: Option<String>,
    /// The engine the preparation is shown for: it decides whether stress and markup reach synthesis.
    pub engine: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct TextPreview {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drama_ipa: Option<serde_json::Value>,
    pub prepared: prep::Prepared,
    pub words: Vec<stress::WordNote>,
    pub stress_applied: bool,
    pub stress_missing: bool,
}

pub(crate) fn prepare_text(p: &SpeechPaths, request: PrepareText) -> Result<TextPreview, String> {
    prepare_text_with(p, request, |text| stress_engine::shared(&p.models_root)?.annotate(text))
}

fn prepare_text_with(
    p: &SpeechPaths,
    request: PrepareText,
    annotate: impl FnOnce(&str) -> Result<stress::Stressed, String>,
) -> Result<TextPreview, String> {
    let mut project = match &request.pid {
        Some(pid) => crate::speech::load(&p.workspace, pid)?,
        None => SpeechProject::default(),
    };
    if project.settings.drama_ipa_mode.is_some() {
        super::drama_ipa_receipt::reopen(p, request.pid.as_deref().ok_or("drama_fixture_changed")?, &project)?;
        let b = project.blocks().find(|b| Some(&b.id) == request.block.as_ref()).ok_or("drama_fixture_changed")?;
        if request.text != b.text || request.lang.as_ref().is_some_and(|lang| *lang != project.settings.lang)
            || request.engine.as_ref().is_some_and(|engine| *engine != project.settings.engine)
        {
            return Err("drama_fixture_changed".into());
        }
        let (input, prepared) = super::drama_ipa::prepared(p, &project, b)?;
        return Ok(TextPreview {
            drama_ipa: Some(input.diagnose(p)), prepared, words: Vec::new(),
            stress_applied: false, stress_missing: false,
        });
    }
    if let Some(lang) = &request.lang {
        project.settings.lang = lang.clone();
    }
    let block = request.block.as_ref().and_then(|id| project.blocks().find(|b| &b.id == id));
    // The engine asked about decides whether stress reaches synthesis: the asked one, else the block's, else the project's.
    let engine = match request.engine {
        Some(engine) => {
            if crate::engines::get(&engine).is_none() {
                return Err(t!("speech-engine-unknown", engine = engine.to_string()));
            }
            engine
        }
        None => block.map(|b| project.engine_of(b).to_string()).unwrap_or_else(|| project.settings.engine.clone()),
    };
    let voice = if crate::engines::is_cloud(&engine) {
        jobs::CloudVoice::resolve(p, &project, &engine)?.voice
    } else {
        block.and_then(|b| project.voice_of(b))
    };
    let entries = jobs::checked_dictionary(p, &project)?;
    // The block's language, not the project's: a Russian block in an English project gets placed stress.
    let lang = block.map_or(project.settings.lang.as_str(), |b| project.lang_of(b));
    let russian = stress::is_russian(&request.text, lang);
    let stress = engine != speech_engines::catalog::MAT3 && project.settings.auto_stress && russian && stress_engine::installed(&p.repo_root);
    let options = opts(p, &project, lang, &engine, voice.as_deref(), &entries, stress);
    let mut words = Vec::new();
    let prepared = prepare_with(&request.text, &options, |text| {
        let annotated = annotate(text)?;
        words.clone_from(&annotated.words);
        Ok(annotated)
    })?;
    Ok(TextPreview {
        drama_ipa: None,
        prepared,
        words,
        stress_applied: stress,
        stress_missing: engine != speech_engines::catalog::MAT3 && project.settings.auto_stress && russian && !stress,
    })
}

pub(crate) fn dictionary_counts(p: &SpeechPaths, pid: &str) -> Result<BTreeMap<String, usize>, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let entries = jobs::dictionary(p, &project);
    let text = project.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>().join("\n");
    Ok(pron_dict::counts(&text, &entries).into_iter().collect())
}

#[derive(Serialize)]
pub(crate) struct UnknownWord {
    pub word: String,
    pub count: usize,
    pub why: &'static str,
}

#[derive(Serialize)]
pub(crate) struct UnknownWords {
    pub words: Vec<UnknownWord>,
    pub stress_checked: bool,
}

pub(crate) fn unknown_words(p: &SpeechPaths, pid: &str) -> Result<UnknownWords, String> {
    let project = crate::speech::load(&p.workspace, pid)?;
    let entries = jobs::checked_dictionary(p, &project)?;
    let stresser = if stress_engine::installed(&p.repo_root) {
        Some(stress_engine::shared(&p.models_root)?)
    } else {
        None
    };
    let mut words: BTreeMap<String, (usize, &'static str)> = BTreeMap::new();
    for b in project.blocks().filter(|b| !b.hidden) {
        let voice = jobs::effective_voice(p, &project, b)?;
        let prepared = prepare(
            &b.text,
            &opts(
                p,
                &project,
                project.lang_of(b),
                project.engine_of(b),
                voice.as_deref(),
                &entries,
                false,
            ),
        )?;
        for w in &prepared.unknown {
            words.entry(w.clone()).or_insert((0, "unread")).0 += 1;
        }
        match &stresser {
            Some(stress_engine::Selected::Legacy(s)) => {
                for w in stress::cyrillic_words(&prepared.text).into_iter().filter(|w| !s.knows(w)) {
                    words.entry(w).or_insert((0, "no_stress")).0 += 1;
                }
            }
            Some(s @ stress_engine::Selected::Small(_)) if stress::is_russian(&b.text, project.lang_of(b)) => {
                for note in s.annotate(&prepared.text)?.words.into_iter().filter(|w| w.source == "small") {
                    let word = note.word.replace('+', "").to_lowercase();
                    words.entry(word).or_insert((0, "no_stress")).0 += 1;
                }
            }
            _ => {}
        }
    }
    let mut words: Vec<_> = words
        .into_iter()
        .map(|(word, (count, why))| UnknownWord { word, count, why })
        .collect();
    words.sort_by(|a, b| b.count.cmp(&a.count));
    Ok(UnknownWords {
        words,
        stress_checked: stresser.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::text::pron_dict::Entry;

    use super::*;

    fn paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.to_path_buf(),
            workspace: root.join("workspace"),
            models_root: root.join("models"),
            voices_dir: root.join("voices"),
        }
    }

    fn save_fixture(p: &SpeechPaths, project: &SpeechProject) -> String {
        let pid = sp::new_id();
        let path = crate::speech::project_path(&p.workspace, &pid);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(project).unwrap()).unwrap();
        pid
    }

    fn rule(id: &str, find: &str, say: &str) -> Entry {
        Entry {
            id: id.into(),
            find: find.into(),
            say: say.into(),
            ..Default::default()
        }
    }

    #[test]
    fn ru2a_preview_book_and_regeneration_annotate_the_same_draft_once() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        fs::create_dir(&p.models_root).unwrap();
        crate::engines::models::set_selection(&p.models_root, "ruaccent_version", "v2").unwrap();
        let mut project = sp::from_text("Book", "ИИ за́мок елка 5 книг", "Narrator");
        project.settings.lang = "ru".into();
        project.settings.auto_stress = true;
        project.settings.normalize = true;
        project.dictionary = vec![rule("project", "ИИ", "интелле́кт")];
        for engine in ["qwen3-tts-ru", "supertonic", "qwen3-tts", "higgs", "drama3"] {
            project.settings.engine = engine.into();
            let pid = save_fixture(&p, &project);
            let block = project.blocks().next().unwrap();
            let calls = std::cell::Cell::new(0);
            let annotate = |text: &str| {
                calls.set(calls.get() + 1);
                assert_eq!(text, "интелл+ект з+амок елка пять книг");
                Ok(stress::Stressed { text: text.replace("елка", "ёлка"), words: Vec::new() })
            };
            let preview = prepare_text_with(&p, PrepareText {
                text: block.text.clone(), pid: Some(pid), block: Some(block.id.clone()), lang: None, engine: None,
            }, annotate).unwrap();
            assert_eq!(calls.get(), 1);
            let entries = jobs::checked_dictionary(&p, &project).unwrap();
            let voice = project.voice_of(block);
            let options = opts(&p, &project, project.lang_of(block), project.engine_of(block),
                voice.as_deref(), &entries, sp::stress_applies(&project, block, &block.text));
            for expected_calls in [2, 3] {
                let book = prepare_with(&block.text, &options, annotate).unwrap();
                assert_eq!(calls.get(), expected_calls);
                assert_eq!(book, preview.prepared, "{engine}");
                assert_eq!(book.text, "интелл+ект з+амок ёлка пять книг");
                let expected = if matches!(engine, "qwen3-tts-ru" | "supertonic") {
                    "интелле́кт за́мок ёлка пять книг"
                } else {
                    "интеллект замок ёлка пять книг"
                };
                assert_eq!(book.engine_text, expected, "{engine}");
            }
        }
    }

    #[test]
    fn ru2_host_russian_manual_reading_and_dictionary_match_without_auto_stress() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        fs::create_dir(&p.models_root).unwrap();
        crate::engines::models::set_selection(&p.models_root, "ruaccent_version", "v2").unwrap();
        let mut project = sp::from_text("Book", "З+амок NASA", "Narrator");
        project.settings.auto_stress = false;
        project.settings.engine = "supertonic".into();
        project.settings.lang = "ru".into();
        project.settings.normalize = false;
        for reading in ["НАСА", "Н+аса"] {
            project.dictionary = vec![rule("project", "NASA", reading)];
            let pid = save_fixture(&p, &project);
            let block = project.blocks().next().unwrap();
            let preview = prepare_text(&p, PrepareText {
                text: block.text.clone(), pid: Some(pid.clone()), block: Some(block.id.clone()), lang: None, engine: None,
            }).unwrap();
            let entries = jobs::checked_dictionary(&p, &project).unwrap();
            let book = prepare(&block.text, &opts(&p, &project, project.lang_of(block), project.engine_of(block),
                project.voice_of(block).as_deref(), &entries, sp::stress_applies(&project, block, &block.text))).unwrap();
            assert_eq!(book, preview.prepared);
            assert_eq!(book.text, format!("З+амок {reading}"));
            assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap().blocks().next().unwrap().text, block.text);
        }
    }

    #[test]
    fn ru2_host_preview_and_book_require_selected_package_only_for_russian() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        fs::create_dir(&p.models_root).unwrap();
        let mut project = sp::from_text("Book", "З+амок", "Narrator");
        project.settings.engine = "supertonic".into();
        project.settings.auto_stress = true;
        let pid = save_fixture(&p, &project);
        let file = crate::speech::project_path(&p.workspace, &pid);
        let before = fs::read(&file).unwrap();
        let preview = |text: &str, lang: &str| prepare_text(&p, PrepareText {
            text: text.into(), pid: Some(pid.clone()), block: None, lang: Some(lang.into()), engine: None,
        });
        let book = |text: &str, lang: &str| prepare(text,
            &opts(&p, &project, lang, "supertonic", None, &[], stress::is_russian(text, lang)));
        crate::engines::models::set_selection(&p.models_root, "ruaccent_version", "v2").unwrap();
        assert!(preview("З+амок", "ru").err().unwrap().contains("ruaccent2-small"));
        assert!(book("З+амок", "ru").unwrap_err().contains("ruaccent2-small"));
        let english = preview("Hello", "en").unwrap();
        assert!(!english.stress_missing && !english.stress_applied);
        assert_eq!(english.prepared.engine_text, book("Hello", "en").unwrap().engine_text);
        crate::engines::models::set_selection(&p.models_root, "ruaccent_version", "v1").unwrap();
        assert!(preview("З+амок", "ru").unwrap().stress_missing);
        assert_eq!(fs::read(file).unwrap(), before);
    }

    #[test]
    fn standalone_preview_reports_missing_stress_and_does_not_create_a_project() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let preview = prepare_text(
            &p,
            PrepareText {
                text: "Привет".into(),
                pid: None,
                block: None,
                lang: None,
                engine: None,
            },
        )
        .unwrap();
        assert_eq!(preview.prepared.text, "Привет");
        assert!(!preview.stress_applied);
        assert!(preview.stress_missing);
        assert!(!p.workspace.exists());
        assert!(!p.models_root.exists());
    }

    #[test]
    fn preview_adapts_for_the_engine_it_is_asked_about() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let ask = |engine: &str| {
            prepare_text(
                &p,
                PrepareText {
                    text: "З+амок стоял.".into(),
                    pid: None,
                    block: None,
                    lang: Some("ru".into()),
                    engine: Some(engine.into()),
                },
            )
            .unwrap()
        };
        let higgs = ask("higgs");
        assert_eq!(higgs.prepared.engine_text, "Замок стоял.", "Higgs places the stress itself");
        assert!(higgs.prepared.ignored.stress, "a hand-made stress is reported as dropped");
        let supertonic = ask("supertonic");
        assert!(supertonic.prepared.engine_text.contains("За\u{301}мок"), "{}", supertonic.prepared.engine_text);
        assert!(!supertonic.prepared.ignored.stress, "the engine reads the acute after the vowel");
        let qwen = ask(crate::engines::qwen_tts::ENGINE_STRESS);
        assert!(qwen.prepared.engine_text.contains("За\u{301}мок"), "{}", qwen.prepared.engine_text);
        assert!(!qwen.prepared.ignored.stress);
    }

    #[test]
    fn an_unknown_engine_asked_for_a_preview_is_an_error_not_a_fallback() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let error = match prepare_text(
            &p,
            PrepareText {
                text: "Привет".into(),
                pid: None,
                block: None,
                lang: Some("ru".into()),
                engine: Some("supertonc".into()),
            },
        ) {
            Ok(_) => panic!("an unknown engine must be an error"),
            Err(error) => error,
        };
        assert!(error.contains("supertonc"), "the cause names the engine: {error}");
    }

    #[test]
    fn preview_reads_the_language_of_the_block_not_of_the_project() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Lang", "Привет", "Narrator");
        project.settings.lang = "en".into();
        project.settings.auto_stress = true;
        let block = &mut project.chapters[0].blocks[0];
        block.lang = "ru".into();
        let (block_id, pid) = (block.id.clone(), save_fixture(&p, &project));
        let preview = prepare_text(
            &p,
            PrepareText {
                text: "Привет".into(),
                pid: Some(pid),
                block: Some(block_id),
                lang: None,
                engine: Some(crate::engines::supertonic::ENGINE.into()),
            },
        )
        .unwrap();
        assert!(preview.stress_missing, "a Russian block of an English project asks for stress");
    }

    #[test]
    fn preview_preserves_dictionary_priority_and_block_scope_without_saving_overrides() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Scope", "NASA", "Narrator");
        project.settings.lang = "en".into();
        project.settings.auto_stress = false;
        project.settings.normalize = false;
        let block = &mut project.chapters[0].blocks[0];
        block.voice = Some("Anna".into());
        block.lang = "ru".into();
        let block_id = block.id.clone();
        project.dictionary.push(Entry {
            lang: "ru".into(),
            voice: "Anna".into(),
            engine: "higgs".into(),
            ..rule("project", "NASA", "НАСА")
        });
        pron_dict::save_global(&p.repo_root, &[rule("global", "NASA", "global")]).unwrap();
        let pid = save_fixture(&p, &project);
        let before = fs::read(crate::speech::project_path(&p.workspace, &pid)).unwrap();
        let preview = prepare_text(
            &p,
            PrepareText {
                text: "NASA".into(),
                pid: Some(pid.clone()),
                block: Some(block_id),
                lang: Some("fr".into()),
                engine: None,
            },
        )
        .unwrap();
        assert_eq!(preview.prepared.text, "НАСА");
        assert_eq!(preview.prepared.steps[0].rule, "project");
        assert!(!preview.stress_applied && !preview.stress_missing);
        let preview = prepare_text(
            &p,
            PrepareText {
                text: "NASA".into(),
                pid: Some(pid.clone()),
                block: Some("absent".into()),
                lang: None,
                engine: None,
            },
        )
        .unwrap();
        assert_eq!(preview.prepared.text, "global");
        assert_eq!(fs::read(crate::speech::project_path(&p.workspace, &pid)).unwrap(), before);
    }

    #[test]
    fn dictionary_counts_include_hidden_blocks_and_both_dictionary_levels() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Counts", "cat cat\n\ncat dog", "Narrator");
        assert_eq!(project.blocks().count(), 2);
        project.chapters[0].blocks[1].hidden = true;
        project.dictionary.push(rule("project", "cat", "kitten"));
        pron_dict::save_global(&p.repo_root, &[rule("global", "cat", "pet"), rule("unused", "mouse", "mice")]).unwrap();
        let pid = save_fixture(&p, &project);
        assert_eq!(
            dictionary_counts(&p, &pid).unwrap(),
            BTreeMap::from([("global".into(), 3), ("project".into(), 3), ("unused".into(), 0),])
        );
    }

    #[test]
    fn unknown_words_use_each_block_scope_skip_hidden_blocks_and_keep_stable_ties() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Unknown", "iPhone iPhone Zebra Apple Scoped\n\nHidden\n\nEnglish", "Narrator");
        project.settings.lang = "ru".into();
        project.chapters[0].blocks[0].engine = Some("qwen3-tts".into());
        project.chapters[0].blocks[0].voice = Some("Anna".into());
        project.chapters[0].blocks[1].hidden = true;
        project.chapters[0].blocks[2].lang = "en".into();
        project.dictionary.push(Entry {
            lang: "ru".into(),
            voice: "Anna".into(),
            engine: "qwen3-tts".into(),
            ..rule("scoped", "Scoped", "слово")
        });
        let pid = save_fixture(&p, &project);
        let before = fs::read(crate::speech::project_path(&p.workspace, &pid)).unwrap();
        let report = unknown_words(&p, &pid).unwrap();
        assert!(!report.stress_checked);
        let words: Vec<_> = report.words.iter().map(|w| (w.word.as_str(), w.count, w.why)).collect();
        assert_eq!(words, [("iPhone", 2, "unread"), ("Apple", 1, "unread"), ("Zebra", 1, "unread")]);
        assert_eq!(fs::read(crate::speech::project_path(&p.workspace, &pid)).unwrap(), before);
    }
}

pub fn voice_tag(voices: &Path, name: Option<&str>) -> String {
    VoiceTag::read(voices, name).current
}

pub(super) struct VoiceTag {
    pub current: String,
    pub generation: Option<std::rc::Rc<crate::voices::VoiceGeneration>>,
    pub previous: Option<String>,
    file: Option<(String, u64)>,
}

impl VoiceTag {
    pub fn preset(name: &str) -> Self {
        Self { current: format!("preset:{name}"), file: None, generation: None, previous: None }
    }

    pub fn read(voices: &Path, name: Option<&str>) -> Self {
        let Some(name) = name else { return Self { current: "base".into(), file: None, generation: None, previous: None } };
        let missing = || Self { current: format!("missing:{name}"), file: None, generation: None, previous: None };
        let Some(audio) = crate::voices::audio_path(voices, name) else { return missing() };
        let Some(generation) = crate::voices::lookup_result(crate::voices::VoiceGeneration::read(voices, name)) else {
            return missing();
        };
        let (size, modified) = match std::fs::metadata(&audio).and_then(|m| Ok((m.len(), m.modified()?))) {
            Ok(info) => info,
            Err(e) => {
                eprintln!("speech: {}: {e}", audio.display());
                return missing();
            }
        };
        let stamp = match modified.duration_since(std::time::UNIX_EPOCH) {
            Ok(stamp) => stamp,
            Err(e) => {
                eprintln!("speech: {}: {e}", audio.display());
                return missing();
            }
        };
        let transcript = generation.transcript().unwrap_or_default();
        let hash = blake3::hash(transcript.as_bytes());
        let seconds = stamp.as_secs();
        let legacy = format!("{name}|{size}|{seconds}|{hash}");
        let previous = if stamp.subsec_nanos() == 0 {
            legacy.clone()
        } else {
            format!("{name}|{size}|{seconds}.{:09}|{hash}", stamp.subsec_nanos())
        };
        Self {
            current: generation.signature(), file: Some((legacy, seconds)),
            generation: Some(std::rc::Rc::new(generation)), previous: Some(previous),
        }
    }

    pub fn legacy(&self, created: u64, own_ref: bool) -> Option<&str> {
        // Take creation was truncated to seconds: ordering within that second is unknowable.
        match &self.file {
            Some((tag, seconds)) => (own_ref || *seconds < created).then_some(tag),
            None if !own_ref && self.current.starts_with("missing:") => None,
            None => Some(&self.current),
        }
    }
}
