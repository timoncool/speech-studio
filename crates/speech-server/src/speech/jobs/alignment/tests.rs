use super::*;

fn pair() -> SpeechProject {
    let mut book = sp::from_text("Book", "Hello there.\n\nNext line.", "Reader");
    book.settings.lang = "en".into();
    book.settings.engine = DRAMA_TTS.into();
    for b in &mut book.chapters[0].blocks {
        b.active = Some(1);
        b.takes.push(Take {
            n:1, file:format!("{}.wav", b.id), duration:1.0, text:b.text.clone(),
            spoken_text:Some(b.text.clone()), ..Default::default()
        });
    }
    book
}

#[test]
fn languages_require_evidence_and_respect_overrides() {
    let mut book = pair();
    book.settings.lang = "auto".into();
    for (text, lang) in [("Hola", None), ("Hello", None), ("Привет", None), ("Київ", Some("uk")),
        ("文字", None), ("文字かな", Some("ja")), ("Hola мир", None)] {
        book.chapters[0].blocks[0].text = text.into();
        assert_eq!(language(&book, &book.chapters[0].blocks[0]).as_deref(), lang);
    }
    for (a, b, words) in [("ru", "uk", "Слово"), ("es", "en", "Hola"), ("pt", "es", "Olá"), ("zh", "ja", "文字")] {
        book.settings.lang = a.into();
        for line in &mut book.chapters[0].blocks { line.text = words.into(); }
        book.chapters[0].blocks[0].takes[0].text = words.into();
        book.chapters[0].blocks[1].lang = b.into();
        assert!(match_previous(&book, &book.chapters[0].blocks[1]).is_err());
        book.chapters[0].blocks[1].lang = format!("{}-XX", a.to_uppercase());
        assert!(match_previous(&book, &book.chapters[0].blocks[1]).is_ok());
    }
}

#[test]
fn candidate_rechecks_source_bytes_at_publication_and_decision() {
    use crate::audio::wavio::write_mono_f32;
    use director_candidate::{Candidate, hash, verify_trial};
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().into(), workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
    };
    let mut book = pair();
    let dir = takes_dir(&paths, "book");
    std::fs::create_dir_all(&dir).unwrap();
    for b in book.blocks() {
        write_mono_f32(&dir.join(&b.takes[0].file), &[0.1; 24000], SR).unwrap();
    }
    let file = dir.join(&book.chapters[0].blocks[0].takes[0].file);
    let id = book.chapters[0].blocks[1].id.clone();
    let candidate: Candidate = serde_json::from_value(json!({
        "snapshot":"test", "block_id":id, "match_previous":true
    })).unwrap();
    let prepare = || candidate.prepare(&paths, "book", book.clone());
    let inputs = prepare().unwrap();
    write_mono_f32(&file, &[0.2; 24000], SR).unwrap();
    assert_ne!(inputs, prepare().unwrap());
    write_mono_f32(&file, &[0.0; 24000], SR).unwrap();
    assert!(prepare().is_err());
    write_mono_f32(&file, &[0.1; 24000], SR).unwrap();
    let mut view = book.clone();
    let link = propose(&book, &book.chapters[0].blocks[1]).unwrap();
    view.block_mut(&id).unwrap().match_previous = Some(link.clone());
    let target = &view.chapters[0].blocks[1];
    let previous = match_previous(&view, target).unwrap();
    write_mono_f32(&dir.join("candidate.wav"), &[0.3; 24000], SR).unwrap();
    book.block_mut(&id).unwrap().takes.push(Take {
        n:2, file:"candidate.wav".into(), duration:1.0,
        key:block_identity(&paths, &view, target).unwrap().into_render(),
        matched_audio:Some(recording(&paths, "book", &previous).unwrap()),
        alignment_trial:Some(sp::AlignmentTrial { link:Some(link), inputs, audio:hash(&dir.join("candidate.wav")).unwrap() }),
        ..Default::default()
    });
    let verify = || verify_trial(&paths, "book", &book, &book.chapters[0].blocks[1], 2);
    verify().unwrap();
    write_mono_f32(&file, &[0.2; 24000], SR).unwrap();
    assert!(verify().is_err());
    assert!(book.chapters[0].blocks[1].match_previous.is_none());
}

#[test]
fn normal_synthesis_revisits_a_saved_match_after_source_replacement() {
    use crate::audio::wavio::write_mono_f32;
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().into(), workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
    };
    let pid = sp::new_id();
    let mut book = pair();
    book.settings.auto_stress = false;
    let dir = takes_dir(&paths, &pid);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join(&book.chapters[0].blocks[0].takes[0].file);
    write_mono_f32(&wav, &[0.1; 24000], SR).unwrap();
    let link = propose(&book, &book.chapters[0].blocks[1]).unwrap();
    let target = &mut book.chapters[0].blocks[1];
    let id = target.id.clone();
    write_mono_f32(&dir.join(&target.takes[0].file), &[0.3; 24000], SR).unwrap();
    target.own_ref = Some(sp::OwnRef { file: "own.wav".into(), text: "Sample.".into(), whole: true });
    target.match_previous = Some(link);
    target.takes[0].matched_audio = crate::setup::sha256_file(&wav, &|| false).unwrap();
    let key = block_key(&paths, &book, &book.chapters[0].blocks[1]).unwrap();
    book.chapters[0].blocks[1].takes[0].key = key;
    crate::speech::save(&paths.workspace, &pid, &book).unwrap();
    let scope = Scope { ids: Some(vec![id.clone()]), ..Default::default() };
    let skipped = synth_scope(&paths, &pid, &scope, &|_| panic!("unexpected render")).unwrap();
    assert_eq!(skipped["skipped"], 1);
    write_mono_f32(&wav, &[0.2; 24000], SR).unwrap();
    let started = std::cell::Cell::new(false);
    synth_scope(&paths, &pid, &scope, &|event| {
        assert_eq!(event["stage"], "speech_synth");
        started.set(true);
        crate::speech::edit(&paths.workspace, &pid, |fresh| fresh.block_mut(&id).unwrap().hidden = true).unwrap();
    }).unwrap();
    assert!(started.get());
}

#[test]
fn physical_neighbor_or_nothing() {
    let mut book = pair();
    let mut earlier = book.chapters[0].blocks[0].clone();
    earlier.id = "earlier".into();
    book.chapters[0].blocks.insert(0, earlier);
    for i in 0..7 {
        let mut copy = book.clone();
        let b = &mut copy.chapters[0].blocks[1];
        match i {
            0 => b.hidden = true,
            1 => b.takes[0].cut = Some([0.1,0.8]),
            2 => b.active = None,
            3 => b.takes[0].qc = Some(Default::default()),
            4 => b.text.clear(),
            5 => b.speaker = "Other".into(),
            _ => b.match_previous = Some(sp::Alignment { target:b.id.clone(), source:"earlier".into(), baseline_wpm:None }),
        }
        assert!(match_previous(&copy, &copy.chapters[0].blocks[2]).is_err());
    }
    let line = book.chapters[0].blocks.pop().unwrap();
    book.chapters.push(sp::Chapter { id:"next".into(), blocks:vec![line], ..Default::default() });
    assert!(match_previous(&book, &book.chapters[1].blocks[0]).is_err());
}

#[test]
fn retry_changes_key_and_rate_without_mutating_controls() {
    let mut book = pair();
    let key = |book: &SpeechProject| sp::synth_key(book, &book.chapters[0].blocks[1], "base", DRAMA_TTS, 12.0, "");
    let old = key(&book);
    let link = propose(&book, &book.chapters[0].blocks[1]).unwrap();
    book.chapters[0].blocks[1].match_previous = Some(sp::Alignment { baseline_wpm:Some(60.0), ..link });
    let timed = crate::audio::qc::Check {
        passed:true, text_checked:true, timed:vec![("Hello".into(),0.0,0.2), ("there".into(),0.3,0.6)], ..Default::default()
    };
    book.chapters[0].blocks[0].takes[0].qc = Some(timed);
    let before = key(&book);
    assert_ne!(old, before);
    assert_eq!(match_previous(&book, &book.chapters[0].blocks[1]).unwrap().correction, Some(1.08));
    let source = &mut book.chapters[0].blocks[0];
    source.takes.push(Take { n:2, duration:4.0, source:"retry".into(), ..source.takes[0].clone() });
    source.active = Some(2);
    let target = &book.chapters[0].blocks[1];
    let after = match_previous(&book, target).unwrap();
    assert_eq!((after.take.n, after.correction), (2, Some(0.92)));
    assert_ne!(key(&book), before);
    let mut copy = target.clone();
    copy.id = "copy".into();
    book.chapters[0].blocks.push(copy);
    assert!(match_previous(&book, &book.chapters[0].blocks[2]).is_err());
    book.chapters[0].blocks[1].match_previous = None;
    assert_eq!(key(&book), old);
}
