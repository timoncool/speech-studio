use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::project::{self, Block, Settings, SpeechProject};
use super::{drama_ipa_receipt, jobs, storage, SpeechPaths};
use crate::engines::{models::DRAMA_TTS, tts_host};

mod runtime;
pub(crate) use runtime::Permit;

pub(super) const ID: &str = "ru_drama_ipa";
const INVALID: &str = "drama_fixture_changed";
const CASES: [(&str, &str, &str, &str); 4] = [
    ("wind-control", "В этот тёплый весенний день поднялся лёгкий ветер.", "ветер", "ˈvʲetʲɪr"),
    ("stove", "В углу стояла старая печка, а на столе остывал чай.", "печка", "ˈpʲet͡ɕkə"),
    ("meeting", "Наша первая встреча состоялась весной в небольшом кафе.", "встреча", "ˈfstrʲet͡ɕə"),
    ("evening-pair", "В этот тёплый весенний вечер мы решили отправиться на творческий вечер.", "вечер", "ˈvʲet͡ɕɪr"),
];

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode { Plain, Ipa, Compat }

pub(super) fn creation(corpus: Option<&str>, body: &Value) -> Result<Option<Mode>, &'static str> {
    if body.pointer("/settings/drama_ipa_mode").is_some() {
        return Err(INVALID);
    }
    let mode = body.get("drama_ipa_mode");
    if corpus != Some(ID) {
        return if mode.is_some() { Err(INVALID) } else { Ok(None) };
    }
    if body.as_object().ok_or(INVALID)?.keys().any(|key| !matches!(key.as_str(),
        "name" | "corpus" | "key" | "voice" | "engine" | "lang" | "drama_ipa_mode"))
        || body.get("engine").is_some_and(|v| v != DRAMA_TTS)
        || body.get("lang").is_some_and(|v| v != "ru")
    {
        return Err(INVALID);
    }
    match mode {
        None => Ok(Some(Mode::Plain)),
        Some(value) => serde_json::from_value(value.clone()).map(Some).map_err(|_| INVALID),
    }
}

fn settings(mode: Mode, voice: Option<String>) -> Settings {
    let mut settings = Settings {
        drama_ipa_mode: Some(mode), engine: DRAMA_TTS.into(), lang: "ru".into(), voice,
        auto_stress: false, normalize: false, tidy_pauses: false, pause_same_ms: 0, pause_switch_ms: 0,
        ..Default::default()
    };
    settings.params.engine_defaults(&crate::engines::get(DRAMA_TTS).expect("registered Drama 3"));
    settings.params.seed_mode = "fixed".into();
    settings.params.seed = 42;
    settings
}

pub(super) fn project(name: &str, narrator: &str) -> SpeechProject {
    let mut book = project::from_text(name, "", narrator);
    book.settings = settings(Mode::Plain, None);
    book.chapters[0].blocks = CASES.iter().map(|(_, text, _, _)| Block {
        id: project::new_id(), text: (*text).into(), speaker: narrator.into(), ..Default::default()
    }).collect();
    book
}

pub(super) fn validate(book: &SpeechProject) -> Result<(), String> {
    let Some(mode) = book.settings.drama_ipa_mode else {
        if book.blocks().flat_map(|b| &b.takes).any(|t| t.drama_ipa_receipt.is_some()) {
            return Err(INVALID.into());
        }
        return Ok(());
    };
    if book.chapters.len() != 1 || book.chapters[0].blocks.len() != CASES.len()
        || book.settings != settings(mode, book.settings.voice.clone())
        || book.performance.is_some() || !book.reading_revisions.is_empty() || book.ipa_annotations.is_some()
        || !book.dictionary.is_empty() || !book.tracks.is_empty() || !book.cast.is_empty()
        || !book.cast_engines.is_empty() || !book.cast_params.is_empty() || !book.cast_fx.is_empty()
        || !book.suspended_language_blocks.is_empty()
    {
        return Err(INVALID.into());
    }
    let mut ids = std::collections::HashSet::new();
    for (index, b) in book.blocks().enumerate() {
        if b.text != CASES[index].1 || b.id.is_empty() || !ids.insert(&b.id)
            || b.speaker != book.chapters[0].blocks[0].speaker
            || b.start.is_some() || b.end.is_some() || b.pause_ms.is_some() || b.hidden || b.cut_previous
            || !b.direction.is_empty() || b.params.is_some() || b.seed_override.is_some()
            || b.voice.is_some() || b.own_ref.is_some() || b.engine.is_some() || !b.lang.is_empty()
            || b.match_previous.is_some() || !b.ab.is_empty() || !b.fx.is_empty() || b.mix != Default::default()
            || book.voice_of(b) != book.settings.voice || book.lang_of(b) != "ru"
            || book.engine_of(b) != DRAMA_TTS || book.checked_params(b)? != book.settings.params
            || b.takes.len() > 1
        {
            return Err(INVALID.into());
        }
        for take in &b.takes {
            drama_ipa_receipt::verify(book, b, take)?;
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Input {
    pub mode: Mode,
    pub id: &'static str,
    pub source: &'static str,
    pub engine_text: String,
}

impl Input {
    pub(super) fn for_block(book: &SpeechProject, b: &Block) -> Result<Self, String> {
        let mode = book.settings.drama_ipa_mode.ok_or(INVALID)?;
        let index = book.blocks().position(|row| row.id == b.id).ok_or(INVALID)?;
        let &(id, source, word, ipa) = CASES.get(index).ok_or(INVALID)?;
        if b.text != source { return Err(INVALID.into()); }
        let engine_text = match mode {
            Mode::Plain => source.into(),
            Mode::Ipa | Mode::Compat => source.replace(word, &format!("<|phoneme_start|>{ipa}<|phoneme_end|>")),
        };
        Ok(Self { mode, id, source, engine_text })
    }

    pub(super) fn expected(&self) -> String {
        if self.mode == Mode::Compat {
            self.engine_text.replace("et͡ɕ", "etʃʲ")
        } else {
            self.engine_text.clone()
        }
    }
}

pub(super) fn prepared(p: &SpeechPaths, book: &SpeechProject, b: &Block) -> Result<(Input, crate::text::prep::Prepared), String> {
    validate(book)?;
    let input = Input::for_block(book, b)?;
    let entries = jobs::checked_dictionary(p, book)?;
    let options = super::preparation::opts(p, book, "ru", DRAMA_TTS, book.settings.voice.as_deref(), &entries, false);
    let mut draft = super::preparation::prepare(input.source, &options)?;
    if draft.text != input.source || draft.engine_text != input.source || !draft.steps.is_empty() {
        return Err(INVALID.into());
    }
    draft.engine_text.clone_from(&input.engine_text);
    Ok((input, draft))
}

pub(crate) fn preview(p: &SpeechPaths, pid: &str, bid: &str, revision: u64) -> Result<Value, String> {
    if !project::is_pid(pid) || bid.trim().is_empty() { return Err(INVALID.into()); }
    storage::with_snapshot_lock(&p.workspace, pid, false, |snapshot| {
        if crate::app::project_revision_at(&p.workspace.join(pid))? != revision {
            return Err(crate::app::PROJECT_CHANGED.into());
        }
        let book = storage::load_snapshot(&p.workspace, pid, snapshot)?;
        let b = book.blocks().find(|b| b.id == bid).ok_or(INVALID)?;
        let (input, _) = prepared(p, &book, b)?;
        drama_ipa_receipt::reopen(p, pid, &book)?;
        Ok(input.diagnose(p))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn paths(root: &std::path::Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(), workspace: root.join("workspace"),
            models_root: root.join("models"), voices_dir: root.join("voices"),
        }
    }

    #[test]
    fn saved_rows_plain_wire_and_compat_forecast_are_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let p = paths(temp.path());
        let mut book = project("Fixture", "Reader");
        tts_host::mock_fixture(&p.models_root);
        for mode in [Mode::Plain, Mode::Ipa, Mode::Compat] {
            book.settings.drama_ipa_mode = Some(mode);
            for (i, b) in book.blocks().enumerate() {
                let (input, draft) = prepared(&p, &book, b).unwrap();
                let reply = input.diagnose(&p);
                assert_eq!(reply["available"], true);
                assert_eq!(draft.text, CASES[i].1);
                assert_eq!(reply["engine_text"], draft.engine_text);
                let count = if mode == Mode::Plain { 0 } else if i == 3 { 2 } else { 1 };
                assert_eq!(draft.engine_text.matches("<|phoneme_start|>").count(), count);
                assert_eq!(draft.engine_text.matches("<|phoneme_end|>").count(), count);
                assert_eq!(draft.engine_text.matches(CASES[i].3).count(), count);
                assert!(!draft.engine_text.contains("etʃʲ"));
                if mode == Mode::Compat && i != 0 {
                    assert_eq!(input.expected().matches("etʃʲ").count(), count);
                } else {
                    assert_eq!(input.expected(), draft.engine_text);
                }
                if mode == Mode::Plain { assert_eq!(draft.engine_text, b.text); }
                assert!(reply["quality"].is_null() && reply["delivery"].is_null());
            }
        }
        let first = &book.chapters[0].blocks[0];
        let compat = jobs::keys_cached(&p, &book);
        let input = Input::for_block(&book, first).unwrap();
        for reason in ["unsupported_platform", "drama_ipa_symbol_missing", "missing_contract"] {
            let denied = input.diagnostic(Err(reason.into()));
            assert_eq!(denied["reason"], reason);
            assert!(denied["dll_sha256"].is_null() && denied["expected_effective_text"].is_null());
        }
        book.settings.drama_ipa_mode = Some(Mode::Ipa);
        assert_eq!(input.engine_text, Input::for_block(&book, first).unwrap().engine_text);
        assert_ne!(compat[&first.id], jobs::keys_cached(&p, &book)[&first.id]);
    }

    #[test]
    fn no_alternate_reading_or_hidden_timing() {
        let original = project("Fixture", "Reader");
        let mutations: &[fn(&mut SpeechProject)] = &[
            |p| p.settings.timeline = true,
            |p| p.settings.continuation = true,
            |p| p.settings.auto_stress = true,
            |p| p.settings.normalize = true,
            |p| p.settings.qc.takes = 2,
            |p| p.settings.params.seed += 1,
            |p| p.settings.params.speed = 1.1,
            |p| p.chapters[0].blocks[1].start = Some(0.0),
            |p| p.chapters[0].blocks[1].end = Some(1.0),
            |p| p.chapters[0].blocks[2].pause_ms = Some(0),
            |p| p.chapters[0].blocks[2].text.push(' '),
            |p| p.chapters[0].blocks[0].direction = "quiet".into(),
            |p| p.chapters[0].blocks.swap(0, 1),
            |p| { p.reading_revisions.insert("other".into(), "reading".into()); },
        ];
        for change in mutations {
            let mut book = original.clone();
            change(&mut book);
            assert!(validate(&book).is_err());
        }
    }

    #[tokio::test]
    async fn single_mock_dispatch_publishes_only_the_bound_wire_and_audio() {
        let queue = crate::jobs::JobQueue::new();
        let (_, done) = queue.enqueue_awaitable(crate::jobs::JobMeta::new(crate::jobs::JobKind::Synth, Some("fixture")), Box::new(|_| {
            let temp = tempfile::tempdir().unwrap();
            let p = paths(temp.path());
            let pid = "fixture";
            tts_host::mock_fixture(&p.models_root);
            fs::create_dir_all(&p.voices_dir).unwrap();
            crate::audio::wavio::write_mono_f32(&p.voices_dir.join("Anna.wav"), &vec![0.1; 32000], 16000)?;
            crate::voices::write_transcript(&p.voices_dir, "Anna", "Голос.")?;
            let mut book = project("Fixture", "Reader");
            book.settings = settings(Mode::Compat, Some("Anna".into()));
            storage::save(&p.workspace, pid, &book)?;
            let mut invalid = book.clone();
            invalid.chapters[0].blocks[0].start = Some(0.0);
            assert!(jobs::mock_fixture_render(&p, pid, &invalid, &invalid.chapters[0].blocks[3],
                |_| panic!("invalid timing reached host")).is_err());
            let b = &book.chapters[0].blocks[3];
            let mut calls = Vec::new();
            let mut take = jobs::mock_fixture_render(&p, pid, &book, b, |text| calls.push(text.to_owned()))?;
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].matches("<|phoneme_start|>ˈvʲet͡ɕɪr<|phoneme_end|>").count(), 2);
            take.file = format!("{}-1.flac", b.id);
            take.key = jobs::keys_cached(&p, &book)[&b.id].clone();
            let path = jobs::takes_dir(&p, pid).join(&take.file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"mock encoded audio").unwrap();
            book.chapters[0].blocks[3].takes.push(take);
            let mut changed = book.clone();
            project::freeze_selected_sources(&mut book);
            assert!(book.transition_error.is_none());
            let reopened: SpeechProject = serde_json::from_slice(&serde_json::to_vec(&book).unwrap()).unwrap();
            drama_ipa_receipt::reopen(&p, pid, &reopened)?;
            let mut other_mode = reopened.clone();
            other_mode.settings.drama_ipa_mode = Some(Mode::Ipa);
            assert!(drama_ipa_receipt::reopen(&p, pid, &other_mode).is_err());
            let mut forged = serde_json::to_value(&book).unwrap();
            forged["chapters"][0]["blocks"][3]["takes"][0]["drama_ipa_receipt"]["wire"] = "other".into();
            assert!(validate(&serde_json::from_value(forged).unwrap()).is_err());
            fs::write(&path, b"substituted").unwrap();
            assert!(drama_ipa_receipt::reopen(&p, pid, &book).is_err());
            fs::write(crate::engines::models::drama_dll(&p.models_root), b"other").unwrap();
            assert!(drama_ipa_receipt::publish(&mut changed).is_err());
            Ok(Value::Null)
        })).await.unwrap();
        done.await.unwrap().unwrap();
    }
}
