use super::*;
use crate::{audio::wavio::write_mono_f32, engines::{models::DRAMA_TTS, supertonic}};

#[test]
fn side_profile_overrides_are_isolated_and_reopen() {
    use sp::model_profile_tests::params;
    let mut book = sp::from_text("Book", "New phrase.", "Reader");
    book.settings.engine = crate::engines::audio8::ENGINE.into();
    book.settings.params = params(1);
    let mut side = sp::AbSide { engine: book.settings.engine.clone(), ..Default::default() };
    for seed in [2, 3, 2] {
        side.model_profile = params(seed).model_profile;
        let block = &book.chapters[0].blocks[0];
        let chosen = comparison_params(&book, block, &side).unwrap();
        assert_eq!(chosen, Some(params(seed)));
        book.chapters[0].blocks[0].params = chosen;
        let saved = serde_json::to_value(&book).unwrap();
        book = serde_json::from_value(saved).unwrap();
        assert_eq!(book.params_of(&book.chapters[0].blocks[0]), params(seed));
        assert_eq!(book.settings.params, params(1));
    }
    side.engine = DRAMA_TTS.into();
    assert!(comparison_params(&book, &book.chapters[0].blocks[0], &side).is_err());
    side.model_profile = None;
    assert!(comparison_params(&book, &book.chapters[0].blocks[0], &side).unwrap().unwrap().model_profile.is_none());
}

fn fixture(root: &Path, linked: bool) -> (SpeechPaths, String, [sp::AbSide; 2]) {
    let p = SpeechPaths {
        workspace: root.join("workspace"), repo_root: root.into(),
        voices_dir: root.join("voices"), models_root: root.join("models"),
    };
    let mut book = sp::from_text("Book", "Hello there.\n\nNext line.", "Reader");
    book.settings.lang = "en".into();
    book.settings.engine = DRAMA_TTS.into();
    book.settings.one_voice = true;
    book.settings.voice = Some("Reader".into());
    book.settings.continuation = true;
    book.settings.auto_stress = false;
    let dir = takes_dir(&p, "book");
    let refs = p.workspace.join("book/refs");
    for path in [&dir, &refs, &p.voices_dir] { fs::create_dir_all(path).unwrap(); }
    for file in [dir.join("source.wav"), refs.join("own.wav"), p.voices_dir.join("Guest.wav")] {
        write_mono_f32(&file, &[0.2; 24000], SR).unwrap();
    }
    fs::write(p.voices_dir.join("Guest.txt"), "Guest.").unwrap();
    let source = &mut book.chapters[0].blocks[0];
    source.active = Some(1);
    source.takes.push(Take { n:1, file:"source.wav".into(), duration:1.0, text:source.text.clone(),
        spoken_text:Some(source.text.clone()), ..Default::default() });
    let id = book.chapters[0].blocks[1].id.clone();
    let link = linked.then(|| alignment::propose(&book, &book.chapters[0].blocks[1]).unwrap());
    let target = book.block_mut(&id).unwrap();
    target.match_previous = link;
    target.voice = Some("Hidden".into());
    target.own_ref = Some(sp::OwnRef { file:"own.wav".into(), text:"Own.".into(), whole:true });
    crate::speech::save(&p.workspace, "book", &book).unwrap();
    (p, id, [
        sp::AbSide { engine:supertonic::ENGINE.into(), voice:Some("F1".into()), take:97, model_profile: None },
        sp::AbSide { engine:DRAMA_TTS.into(), voice:None, take:98, model_profile: None },
    ])
}

fn run(p: &SpeechPaths, id: &str, sides: &[sp::AbSide], mut hook: impl FnMut(u32) -> Result<(), String>) -> Result<Value, String> {
    compare_with(p, "book", id, sides, &|_| {}, |_, _| panic!("unexpected transcription"),
        |p, pid, view, b, n, _, _, _| {
            hook(n)?;
            let engine = view.engine_of(b);
            let voice = view.voice_of(b).unwrap();
            if n == 1 {
                assert_eq!(engine, sides[0].engine);
                assert_eq!(Some(&voice), sides[0].voice.as_ref());
                assert!(b.own_ref.is_none() && b.match_previous.is_none() && !view.settings.continuation);
            } else {
                assert_eq!(engine, DRAMA_TTS);
                assert_eq!(voice, "Reader");
                assert!(b.own_ref.as_ref().unwrap().whole);
            }
            let matched_audio = b.match_previous.as_ref().map(|_| alignment::recording(p, pid, &alignment::match_previous(view, b).unwrap()).unwrap());
            let captured = (voice == "Guest").then(|| crate::voices::RenderVoice::capture(&p.voices_dir, &voice).unwrap().recording_revision().to_owned());
            let take = Take { n, engine:engine_tag(p, view, engine),
                voice:if n == 2 && matched_audio.is_none() { "ref:own.wav".into() } else { voice },
                matched_audio, text:b.text.clone(), spoken_text:Some(b.text.clone()), ..Default::default() };
            Ok((vec![0.1; 4800], Value::Null, take, captured))
        })
}

#[test]
fn scoped_pair_qc_import_and_vote() {
    for linked in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (p, id, sides) = fixture(root.path(), linked);
        let original = crate::speech::load(&p.workspace, "book").unwrap();
        let result = run(&p, &id, &sides, |n| {
            if n == 2 {
                let path = takes_dir(&p, "book").join("import.wav");
                write_mono_f32(&path, &[0.3; 24000], SR)?;
                crate::speech::edit(&p.workspace, "book", |book| {
                    book.block_mut(&id).unwrap().takes.push(Take { n:7, source:"own".into(), file:"import.wav".into(),
                        duration:1.0, ..Default::default() });
                })?;
            }
            Ok(())
        }).unwrap();
        assert_eq!(result["takes"], json!([8,9]));
        let book = crate::speech::load(&p.workspace, "book").unwrap();
        let b = &book.chapters[0].blocks[1];
        assert_eq!(book.settings, original.settings);
        assert_eq!(book.engine_of(b), DRAMA_TTS);
        assert_eq!(b.active, None);
        assert_eq!(b.match_previous.is_some(), linked);
        for take in &b.takes[1..] {
            assert!(take.qc.as_ref().unwrap().speech_secs.is_some());
            assert!(fs::read(takes_dir(&p,"book").join(&take.file)).unwrap().starts_with(b"fLaC"));
        }
        let token = result["comparison_token"].as_str().unwrap();
        decide(&p, "book", token, Some(0), false).unwrap();
        assert!(decide(&p, "book", token, Some(1), false).is_err());
        let voted = crate::speech::load(&p.workspace, "book").unwrap();
        assert_eq!(voted.settings, original.settings);
        assert_eq!(voted.chapters[0].blocks[0], original.chapters[0].blocks[0]);
        let chosen = &voted.chapters[0].blocks[1];
        assert_eq!(chosen.active, Some(8));
        assert_eq!(chosen.ab[0].sides[0].take, 8);
        assert_eq!(chosen.own_ref, b.own_ref);
        assert!(chosen.match_previous.is_none());
        assert_eq!(voted.engine_of(chosen), supertonic::ENGINE);
    }
}

#[test]
fn failures_do_not_publish_or_advance_revision() {
    for failure in ["invalid", "cancel_a", "cancel_b", "source", "ref", "save", "write"] {
        let root = tempfile::tempdir().unwrap();
        let (p, id, mut sides) = fixture(root.path(), true);
        let dir = p.workspace.join("book");
        let revision = app::project_revision_at(&dir).unwrap();
        let before = fs::read(dir.join("project.json")).unwrap();
        if failure == "invalid" { sides[1].engine = supertonic::ENGINE.into(); sides[1].voice = Some("bad".into()); }
        let result = run(&p, &id, &sides, |n| {
            assert_ne!(failure, "invalid");
            match (failure, n) {
                ("cancel_a", 1) | ("cancel_b", 2) => return Err(crate::jobs::CANCELLED.into()),
                ("source", 2) => write_mono_f32(&takes_dir(&p, "book").join("source.wav"), &[0.3; 24000], SR)?,
                ("ref", 1) => write_mono_f32(&dir.join("refs/own.wav"), &[0.3; 24000], SR)?,
                ("save", 2) => fs::create_dir(dir.join("project.json.tmp")).unwrap(),
                ("write", 2) => fs::write(takes_dir(&p, "book").join(format!("{id}-2.flac")), b"occupied").unwrap(),
                _ => {}
            }
            Ok(())
        });
        assert!(result.is_err(), "{failure}: {result:?}");
        assert_eq!(fs::read(dir.join("project.json")).unwrap(), before);
        assert_eq!(app::project_revision_at(&dir).unwrap(), revision);
        let takes = takes_dir(&p, "book");
        if failure == "write" {
            assert_eq!(fs::read(takes.join(format!("{id}-2.flac"))).unwrap(), b"occupied");
        }
        assert_eq!(fs::read_dir(takes).unwrap().count(), if failure == "write" { 2 } else { 1 });
    }
}

#[test]
fn tie_or_changed_evidence() {
    for change in ["tie", "source", "side", "own"] {
        let root = tempfile::tempdir().unwrap();
        let (p, id, mut sides) = fixture(root.path(), true);
        sides[0].engine = DRAMA_TTS.into();
        sides[0].voice = Some("Guest".into());
        let result = run(&p, &id, &sides, |_| Ok(())).unwrap();
        let dir = p.workspace.join("book");
        let revision = app::project_revision_at(&dir).unwrap();
        let mut expected = crate::speech::load(&p.workspace, "book").unwrap();
        let file = match change {
            "source" => Some(takes_dir(&p,"book").join("source.wav")),
            "side" => Some(p.voices_dir.join("Guest.wav")),
            "own" => Some(dir.join("refs/own.wav")),
            _ => None,
        };
        if let Some(path) = file { write_mono_f32(&path, &[0.4; 24000], SR).unwrap(); }
        let vote = decide(&p, "book", result["comparison_token"].as_str().unwrap(), None, false);
        if change == "tie" {
            vote.unwrap();
            sides[0].take = 1;
            sides[1].take = 2;
            expected.block_mut(&id).unwrap().ab.push(sp::AbVote { sides:sides.to_vec(), picked:None });
        } else {
            assert!(vote.is_err());
            assert_eq!(app::project_revision_at(&dir).unwrap(), revision);
        }
        assert_eq!(crate::speech::load(&p.workspace, "book").unwrap(), expected);
    }
}
