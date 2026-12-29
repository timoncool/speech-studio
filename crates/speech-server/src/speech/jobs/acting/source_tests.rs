use super::*;
use source::{choose, Choice, Reference};
use std::fs;

fn paths(root: &Path) -> SpeechPaths {
    SpeechPaths {
        repo_root: root.into(), workspace: root.join("workspace"),
        models_root: root.join("models"), voices_dir: root.join("voices"),
    }
}

fn pair() -> SpeechProject {
    let mut book = sp::from_text("Book", "Hello there.\n\nNext line.", "Reader");
    book.settings.engine = models::DRAMA_TTS.into();
    book.settings.lang = "en".into();
    book.settings.voice = Some("Anna".into());
    book.settings.one_voice = true;
    book.settings.continuation = true;
    book.settings.auto_stress = false;
    let first = &mut book.chapters[0].blocks[0];
    first.active = Some(1);
    first.takes.push(Take {
        n: 1, file: "one.wav".into(), duration: 1.0, text: first.text.clone(),
        spoken_text: Some(first.text.clone()), ..Default::default()
    });
    book
}

#[test]
fn wrong_take_never_falls_through_to_own() {
    let mut book = pair();
    book.chapters[0].blocks[1].own_ref = Some(sp::OwnRef {
        file: "own.wav".into(), text: "Own.".into(), whole: true,
    });
    let lines = &book.chapters[0].blocks;
    let mut link = pt::MatchPrevious { block: lines[0].id.clone(), take: 2 };
    assert!(choose(&book, &lines[1], Some(&link), 12.0).is_err());
    link.take = 1;
    assert!(matches!(choose(&book, &lines[1], Some(&link), 12.0),
        Ok(Choice::Previous(pt::LinkMode::Explicit, _, _))));
    assert!(matches!(choose(&book, &lines[1], None, 12.0), Ok(Choice::Own(_))));
    let live = alignment::propose(&book, &lines[1]).unwrap();
    book.chapters[0].blocks[1].match_previous = Some(live);
    let current = &book.chapters[0].blocks[1];
    assert!(matches!(choose(&book, current, None, 12.0), Ok(Choice::Previous(pt::LinkMode::Live, _, _))));
    assert!(current.match_previous.is_some() && current.own_ref.is_some());
    book.chapters[0].blocks[0].hidden = true;
    assert!(choose(&book, &book.chapters[0].blocks[1], None, 12.0).is_err());
}

#[test]
fn ordinary_book_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut book = pair();
    book.settings.engine = "higgs".into();
    let before = hash(&book).unwrap();
    let line = &book.chapters[0].blocks[1];
    assert!(matches!(choose(&book, line, None, 12.0), Ok(Choice::Previous(pt::LinkMode::Automatic, _, _))));
    assert!(Reference::capture(&p, "book", &book, line, "Anna", None, &[], 1, 12.0, "higgs:q8_0").is_err());
    assert!(sp::continuation_source(&book, line).is_some());
    assert_eq!(before, hash(&book).unwrap());
    book.settings.continuation = false;
    assert!(matches!(choose(&book, &book.chapters[0].blocks[1], None, 12.0), Ok(Choice::Library)));
    assert!(!p.workspace.exists() && !p.models_root.exists());
}

#[test]
fn rotated_pair_and_replacement() {
    use crate::voices::{self, ref_pick::Word};
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    fs::create_dir(&p.voices_dir).unwrap();
    let wav = p.voices_dir.join("Anna.wav");
    let words = [
        Word { word: "First.".into(), start: 0.5, end: 2.5 },
        Word { word: "Best.".into(), start: 4.5, end: 7.5 },
        Word { word: "Last.".into(), start: 9.5, end: 12.0 },
    ];
    let mut pcm: Vec<f32> = (0..14 * 16000).map(|i| {
        let at = i as f64 / 16000.0;
        let loud = words.iter().any(|w| w.start <= at && at < w.end) && i / 1600 % 2 != 0;
        let amplitude = if loud { 0.4 } else { 0.00004 };
        amplitude * (i as f32 * std::f32::consts::TAU * 220.0 / 16000.0).sin()
    }).collect();
    crate::audio::wavio::write_mono_f32(&wav, &pcm, 16000).unwrap();
    voices::write_words(&p.voices_dir, "Anna", &words).unwrap();
    voices::write_transcript(&p.voices_dir, "Anna", "Full.").unwrap();
    voices::write_card(&p.voices_dir, "Anna", &voices::VoiceCard { rotate: true, ..Default::default() }).unwrap();
    let book = pair();
    let line = &book.chapters[0].blocks[0];
    let capture = |turn| Reference::capture(&p, "book", &book, line, "Anna", None, &[], turn, 3.0, models::DRAMA_TTS).unwrap();
    let first = capture(1);
    let piece = first.piece.as_ref().unwrap();
    assert_eq!(piece.text.as_deref(), Some("Best."));
    assert_eq!(piece.audio.sample_rate, 16000);
    assert_eq!(piece.audio.from, 69600);
    assert_eq!(piece.audio.to - piece.audio.from, piece.pcm.len() as u32);
    let mut second = capture(2);
    assert_eq!(second.piece.as_ref().unwrap().text.as_deref(), Some("Last."));
    assert_eq!(second.fingerprint, first.fingerprint);
    assert_ne!(second.piece.as_ref().unwrap().audio, piece.audio);
    let mut language = language_plan();
    language.voice_ref_lang = Some(language.speech_lang.clone());
    let mode = Some(pt::Requested::XVectorOnly);
    assert!(second.policy(models::DRAMA_TTS, pt::VoiceKind::Clone, mode, &language).is_err());
    let policy = second.policy("qwen3-tts", pt::VoiceKind::Clone, mode, &language).unwrap().unwrap();
    assert!(policy.transcript_hash.is_none() && second.piece.as_ref().unwrap().text.is_none());
    assert!(second.policy("qwen3-tts", pt::VoiceKind::Clone, Some(pt::Requested::InContext), &language).is_err());
    assert_eq!(voices::read_transcript(&p.voices_dir, "Anna").as_deref(), Some("Full."));
    let retained = piece.pcm.clone();
    first.verify(&p).unwrap();
    first.verify(&p).unwrap();
    assert_eq!(piece.pcm, retained);
    let original = fs::metadata(&wav).unwrap();
    pcm[80001] = 0.7;
    crate::audio::wavio::write_mono_f32(&wav, &pcm, 16000).unwrap();
    fs::File::options().write(true).open(&wav).unwrap().set_modified(original.modified().unwrap()).unwrap();
    assert_eq!(fs::metadata(&wav).unwrap().len(), original.len());
    assert!(first.verify(&p).is_err());
    assert_eq!(piece.pcm, retained);
    assert!(!p.workspace.exists() && !p.models_root.exists());
}

#[test]
fn weights_and_root() {
    let root = tempfile::tempdir().unwrap();
    let mut p = paths(root.path());
    let dir = p.models_root.join("higgs-q8_0");
    fs::create_dir_all(&dir).unwrap();
    fs::write(p.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
    let file = dir.join("q8_0.gguf");
    fs::write(&file, b"first").unwrap();
    let original = artifacts(&p, "higgs", false).unwrap();
    fs::write(&file, b"other").unwrap();
    assert_ne!(original, artifacts(&p, "higgs", false).unwrap());
    p.models_root = root.path().join("other");
    assert!(artifacts(&p, "higgs", false).is_err());
    assert!(!p.models_root.exists());
}

#[test]
fn seed_is_bound_once() {
    let book = pair();
    let line = &book.chapters[0].blocks[1];
    let mut params = tts_host::Params::default();
    params.seed_mode = "random".into();
    let chosen = seed(line, &params, 2, None).unwrap();
    assert_eq!(chosen, seed(line, &params, 2, Some(&chosen.to_string())).unwrap());
    assert!(seed(line, &params, 2, Some(&tts_host::SEED_RANGE.to_string())).is_err());
    params.seed_mode = "inc".into();
    params.seed = 45;
    assert_eq!(seed(line, &params, 2, None).unwrap(), 46);
    assert_eq!(seed(line, &params, 2, Some("47")).unwrap(), 47);
}

#[test]
fn neighbor_and_language() {
    let mut book = pair();
    let key = |book: &SpeechProject| neighbors(book, &book.chapters[0].blocks[1], &[]).unwrap();
    let before = key(&book);
    book.chapters[0].blocks[0].text.push('!');
    assert_ne!(before, key(&book));
    book.chapters[0].blocks[0].text.pop();
    assert_eq!(before, key(&book));
    book.chapters[0].blocks[1].lang = "fr".into();
    assert_ne!(before, key(&book));
}

fn language_plan() -> pt::LanguagePlan {
    let lang = pt::Language { selected: "en".into(), effective: "en".into(), source: pt::LanguageSource::Block,
        engine_code: None, pronunciation: None };
    pt::LanguagePlan {
        source_lang: lang.clone(), text_lang: lang.clone(), speech_lang: lang,
        voice_ref_lang: None, sample_lang: None, direction_lang: None, segments: Vec::new(),
        profile: pt::ReadingProfile { id: "reader".into(), version: "1".into(), rules: Vec::new(),
            segmenter: "words".into(), alignment_unit: "word".into(), metric_unit: "word".into(), pronunciation: Vec::new() },
    }
}

#[test]
fn both_dictionaries() {
    use crate::text::pron_dict::{self, Entry};
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut book = pair();
    let line = &book.chapters[0].blocks[1];
    let revision = pt::TextRevision { id: line.id.clone(), rev: 1, digest: pt::digest(&line.text) };
    let reading = pt::Reading { original: revision.clone(), selected: revision, approved: true,
        requires_translation: false, prepared_digest: pt::digest(&line.text) };
    let plan = language_plan();
    let mapped = crate::speech::preparation::reading_map::prepare(
        &p, &book, line, &line.text, &reading, &plan, &|_| true,
    ).unwrap();
    let check = |book: &SpeechProject| replay_dictionary::capture(
        &p, book, &book.chapters[0].blocks[1], &mapped, &reading, &plan,
    );
    check(&book).unwrap();
    let rule = Entry { id: "test".into(), find: "Next".into(), say: "Last".into(), ..Default::default() };
    book.dictionary.push(rule.clone());
    assert!(check(&book).is_err());
    book.dictionary.clear();
    check(&book).unwrap();
    pron_dict::save_global(&p.repo_root, &[rule]).unwrap();
    assert!(check(&book).is_err());
}
