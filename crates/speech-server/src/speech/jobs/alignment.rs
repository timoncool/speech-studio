use super::{block_key, ref_limit, sp, Block, SpeechPaths, SpeechProject, Take, SR};
#[cfg(test)]
use crate::engines::models::DRAMA_TTS;
use crate::speech::{director_review, review_montage};
use std::path::PathBuf;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::speech) struct Previous {
    pub block: String,
    pub take: u32,
}

pub(super) struct Reference {
    _dir: tempfile::TempDir,
    pub wav: PathBuf,
    pub spoken: String,
    pace: Option<f64>,
    pub info: sp::Alignment,
}

fn snapshot<'a>(
    p: &SpeechPaths,
    pid: &str,
    project: &'a SpeechProject,
    right: &Block,
    id: &str,
    n: u32,
) -> Result<Option<(&'a Take, PathBuf, String)>, String> {
    let Some((left, take)) = sp::previous_match(project, right) else {
        return Ok(None);
    };
    if left.id != id || take.n != n || !(0.5..=ref_limit(&p.models_root).min(12.0)).contains(&take.duration) {
        return Ok(None);
    }
    let key = block_key(p, project, left)?;
    if take.key != key {
        return Ok(None);
    }
    let path = review_montage::take_path(p, pid, take)?;
    let hash = crate::setup::sha256_file(&path, &crate::jobs::cancelled)
        .map_err(|err| format!("{}: {err}", path.display()))?
        .ok_or_else(|| crate::jobs::CANCELLED.to_string())?;
    let fingerprint = director_review::digest(&(
        &left.id,
        key,
        take,
        hash,
        left.pause_ms,
        right.active,
        right.approved_take,
    ))?;
    Ok(Some((take, path, fingerprint)))
}

pub(super) fn linked(p: &SpeechPaths, pid: &str, project: &SpeechProject, right: &Block) -> Result<Reference, String> {
    let (left, take) = sp::previous_match(project, right).ok_or_else(|| t!("director-review-match-unavailable"))?;
    prepare(p, pid, project, right, &Previous { block: left.id.clone(), take: take.n })
}

pub(super) fn prepare(
    p: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    right: &Block,
    source: &Previous,
) -> Result<Reference, String> {
    let unavailable = || t!("director-review-match-unavailable");
    let (take, path, fingerprint) =
        snapshot(p, pid, project, right, &source.block, source.take)?.ok_or_else(unavailable)?;
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let wav = dir.path().join("previous.wav");
    if (crate::audio::media::duration(&path)? - take.duration).abs() > 0.05 {
        return Err(unavailable());
    }
    crate::audio::media::extract_audio(&path, &wav, SR, 1)?;
    let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    if sr != SR || (samples.len() as f64 / SR as f64 - take.duration).abs() > 0.05 {
        return Err(unavailable());
    }
    let pace = pace(&samples, &take.spoken, &take.text);
    Ok(Reference {
        _dir: dir,
        wav,
        spoken: take.spoken.trim().into(),
        pace,
        info: sp::Alignment {
            block: source.block.clone(),
            take: source.take,
            fingerprint,
            rate: 1.0,
        },
    })
}

pub(super) fn current(
    p: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    right: &Block,
    info: &sp::Alignment,
) -> Result<bool, String> {
    Ok(snapshot(p, pid, project, right, &info.block, info.take)?.is_some_and(|(_, _, hash)| hash == info.fingerprint))
}

pub(in crate::speech) fn can_accept(
    p: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    right: &Block,
    candidate: &Take,
) -> Result<bool, String> {
    let Some(info) = &candidate.alignment else {
        return Ok(!right.match_previous);
    };
    Ok(candidate.flawed.is_empty()
        && candidate.qc.as_ref().is_some_and(|qc| qc.text_checked && qc.ok())
        && candidate.key == block_key(p, project, right)?
        && current(p, pid, project, right, info)?)
}

fn pace(samples: &[f32], spoken: &str, text: &str) -> Option<f64> {
    if crate::text::markup::has_explicit_pause(text) {
        return None;
    }
    let count = crate::audio::flags::syllables(spoken);
    let seconds = crate::audio::trim::trim_edges(samples, SR).0.len() as f64 / SR as f64;
    (count >= 4 && seconds >= 1.0).then(|| count as f64 / seconds)
}

fn correction(before: Option<f64>, after: Option<f64>) -> f64 {
    match before.zip(after).map(|(a, b)| a / b) {
        Some(rate) if (rate - 1.0).abs() > 0.03 => rate.clamp(0.92, 1.08),
        _ => 1.0,
    }
}

impl Reference {
    pub(super) fn measure(&self, samples: &[f32], spoken: &str, text: &str) -> sp::Alignment {
        sp::Alignment {
            rate: correction(self.pace, pace(samples, spoken, text)),
            ..self.info.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::qc::Check;

    #[test]
    fn director_correction_respects_pauses_short_lines_and_expression() {
        assert_eq!(correction(Some(4.0), Some(2.0)), 1.08);
        assert_eq!(correction(Some(2.0), Some(4.0)), 0.92);
        assert_eq!(correction(Some(4.0), Some(4.1)), 1.0);
        assert_eq!(correction(None, Some(4.0)), 1.0);
        let samples = vec![0.16; SR as usize * 2];
        assert!(pace(&samples, "Да", "Да").is_none());
        assert!(pace(&samples, "Проверяем", "[pause 600ms] Проверяем").is_none());
        assert_eq!(pace(&samples, "Проверяем", "Проверяем"), Some(2.0));
    }

    fn poem() -> SpeechProject {
        let mut project = SpeechProject::default();
        project.settings.engine = DRAMA_TTS.into();
        project.settings.voice = Some("Narrator".into());
        project.settings.lang = "ru".into();
        let line = |id: &str| Block {
            id: id.into(),
            speaker: "Narrator".into(),
            text: "Проверяем".into(),
            active: Some(1),
            takes: vec![Take {
                n: 1,
                file: format!("{id}.wav"),
                voice: "Narrator".into(),
                engine: DRAMA_TTS.into(),
                spoken: "Проверяем".into(),
                duration: 2.0,
                ..Default::default()
            }],
            ..Default::default()
        };
        project.chapters = vec![sp::Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![line("a"), line("b")],
        }];
        project
    }

    #[test]
    fn auto_language_separates_director_references_and_uses_explicit_overrides() {
        let mut project = poem();
        project.settings.lang = "auto".into();
        let can_match = |p: &SpeechProject| {
            let right = &p.chapters[0].blocks[1];
            assert_eq!(sp::previous_match(p, right).is_some(), sp::continuation_index(p).contains_key("b"));
            sp::previous_match(p, right).is_some()
        };
        project.chapters[0].blocks[1].match_previous = true;
        for (text, expected) in [
            ("[rate:1.1]<whisper>你好，世界！</whisper>", "zh"),
            ("東京に行く", "ja"), ("한국어", "ko"), ("Hello!", "en"), ("Привет!", "ru"),
            ("مرحبا", "ar"), ("שלום", "he"), ("Γεια", "el"), ("你好 hello", "auto"), ("123…", "auto"),
        ] {
            project.chapters[0].blocks[0].text = text.into();
            let shown = sp::with_status(&project, &Default::default());
            assert_eq!(shown["status"]["a"]["review_lang"], expected);
            project.chapters[0].blocks[1].text = text.into();
            assert_eq!(can_match(&project), expected != "auto");
        }
        project.chapters[0].blocks[0].text = "你好".into();
        project.chapters[0].blocks[1].text = "Hello".into();
        assert!(!can_match(&project));
        project.chapters[0].blocks.swap(0, 1);
        project.chapters[0].blocks[0].match_previous = false;
        project.chapters[0].blocks[1].match_previous = true;
        assert!(sp::previous_match(&project, &project.chapters[0].blocks[1]).is_none());
        project.chapters[0].blocks[0].lang = "zh".into();
        assert!(sp::previous_match(&project, &project.chapters[0].blocks[1]).is_some());
        project.settings.lang = "de".into();
        assert_eq!(sp::review_language(&project, &project.chapters[0].blocks[1]), "de");
        assert!(sp::previous_match(&project, &project.chapters[0].blocks[1]).is_none());
    }

    #[test]
    fn director_requires_an_immediate_safe_source() {
        let ok = |p: &SpeechProject| sp::previous_match(p, p.blocks().last().unwrap()).is_some();
        assert!(ok(&poem()));
        let cases: &[fn(&mut Block)] = &[
            |b| b.speaker = "Other".into(),
            |b| b.lang = "de".into(),
            |b| b.pause_ms = Some(-1),
            |b| b.active = None,
            |b| b.match_previous = true,
            |b| b.takes[0].cut = Some([0.0, 1.0]),
            |b| b.takes[0].spoken.clear(),
            |b| b.takes[0].flawed.push("stretched".into()),
            |b| b.takes[0].qc = Some(Check::default()),
            |b| b.takes[0].voice = "Other".into(),
            |b| {
                b.takes[0].alignment = Some(sp::Alignment {
                    block: "earlier".into(),
                    take: 1,
                    rate: 1.0,
                    fingerprint: String::new(),
                })
            },
        ];
        for change in cases {
            let mut p = poem();
            change(&mut p.chapters[0].blocks[0]);
            assert!(!ok(&p));
        }
        let mut p = poem();
        p.chapters[0].blocks.insert(1, Block::default());
        assert!(!ok(&p));
        p.chapters[0].blocks[1].hidden = true;
        assert!(ok(&p));
        let mut chapter = p.chapters[0].clone();
        chapter.blocks = p.chapters[0].blocks.split_off(2);
        p.chapters.push(chapter);
        assert!(!ok(&p));
    }

    #[test]
    fn explicit_comparison_voice_overrides_links_and_single_voice_only_for_the_render() {
        let mut original = poem();
        original.settings.one_voice = true;
        original.settings.continuation = true;
        let block = &mut original.chapters[0].blocks[1];
        block.match_previous = true;
        block.own_ref = Some(sp::OwnRef { file: "old.wav".into(), ..Default::default() });
        block.voice = Some("Ignored".into());
        let source = &original.chapters[0].blocks[1];
        for (engine, voice, linked, expected) in [
            (DRAMA_TTS, None, true, "Narrator"),
            (DRAMA_TTS, Some("New"), false, "New"),
            ("higgs", None, false, "Narrator"),
            ("higgs", Some("New"), false, "New"),
        ] {
            let mut trial = original.clone();
            let b = super::super::comparison_render(&mut trial, source, engine, voice).unwrap();
            assert_eq!(trial.engine_of(&b), engine);
            assert_eq!(trial.voice_of(&b).as_deref(), Some(expected));
            assert_eq!(b.match_previous, linked);
            assert_eq!(b.own_ref.is_some(), linked);
            assert_eq!(sp::continuation_source(&trial, &b).is_some(), linked);
        }
        assert_eq!(original.voice_of(source).as_deref(), Some("Narrator"));
        let mut take = Take { source: "director_candidate".into(), voice: "New".into(), engine: DRAMA_TTS.into(), ..Default::default() };
        assert_eq!(super::super::comparison_voice(&take).unwrap().as_deref(), Some("New"));
        take.voice = "ref:old.wav".into();
        assert!(super::super::comparison_voice(&take).unwrap().is_none());
        take.voice = "../outside".into();
        assert!(super::super::comparison_voice(&take).is_err());
        take.engine = format!("{}:int8", crate::engines::supertonic::ENGINE);
        take.voice = "F1".into();
        assert!(!super::super::has_similarity_reference(&take));
        assert!(super::super::comparison_voice(&take).unwrap().is_none());
    }

    #[test]
    fn comparison_keys_capture_the_recognised_reference_and_detect_later_edits() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            workspace: root.path().join("projects"),
            repo_root: root.path().into(),
            models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"),
        };
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        std::fs::write(p.voices_dir.join("Alternative.wav"), b"alternate audio").unwrap();
        let project = poem();
        let source = &project.chapters[0].blocks[1];
        let before_source = block_key(&p, &project, source).unwrap();
        let mut ab = project.clone();
        let ab_block = super::super::comparison_render(&mut ab, source, DRAMA_TTS, Some("Alternative")).unwrap();
        let mut director = project.clone();
        let director_block = super::super::director_render(&mut director, source, Some("Alternative"), Some(1.1)).unwrap();
        let ab_key = || block_key(&p, &ab, &ab_block).unwrap();
        let director_key = || block_key(&p, &director, &director_block).unwrap();
        let without_transcript = (ab_key(), director_key());
        super::super::prepare_comparison_voice(&p, &ab, &ab_block, false, |paths, voice, lang| {
            assert_eq!((voice, lang), ("Alternative", "ru"));
            std::fs::write(paths.voices_dir.join("Alternative.txt"), "Проверяем").map_err(|err| err.to_string())
        }).unwrap();
        let after_preparation = (ab_key(), director_key());
        assert_ne!(without_transcript.0, after_preparation.0);
        assert_ne!(without_transcript.1, after_preparation.1);
        super::super::prepare_comparison_voice(&p, &director, &director_block, false, super::super::ensure_clone_transcript).unwrap();
        assert_eq!((ab_key(), director_key()), after_preparation);
        std::fs::write(p.voices_dir.join("Alternative.txt"), "Изменили").unwrap();
        assert_ne!(ab_key(), after_preparation.0);
        assert_ne!(director_key(), after_preparation.1);
        assert_eq!(block_key(&p, &project, source).unwrap(), before_source);
    }

    #[test]
    fn comparison_qc_uses_the_words_the_chosen_reference_actually_synthesized() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            workspace: root.path().join("projects"),
            repo_root: root.path().into(),
            models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"),
        };
        let mut project = poem();
        project.settings.lang = "en".into();
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: "example".into(),
            find: "Greet".into(),
            say: "Hello".into(),
            voice: "Narrator".into(),
            ..Default::default()
        });
        let block = &mut project.chapters[0].blocks[1];
        block.text = "Greet.".into();
        let block = &project.chapters[0].blocks[1];
        let mut take = Take { source: "director_candidate".into(), voice: "Alternative".into(),
            text: block.text.clone(), spoken: "Welcome.".into(), ..Default::default() };
        let check = |take: &Take| super::super::take_check_text(&p, &project, block, take).unwrap();
        assert_eq!(check(&take), "Welcome.");
        take.source = "ab".into();
        assert_eq!(check(&take), "Welcome.");
        take.spoken.clear();
        assert_eq!(check(&take), "Hello.");
    }

    #[test]
    fn linked_render_follows_active_audio_across_voice_changes() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            workspace: root.path().join("projects"),
            repo_root: root.path().into(),
            models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"),
        };
        let pid = "switchfixture";
        let dir = super::super::takes_dir(&p, pid);
        std::fs::create_dir_all(&dir).unwrap();
        let mut project = poem();
        let key = |book: &SpeechProject| {
            let k = block_key(&p, book, &book.chapters[0].blocks[1]).unwrap();
            assert_eq!(k, super::super::keys_cached(&p, book)["b"]);
            assert_eq!(k, super::super::keys_for_listing(&p, book, &[])["b"]);
            k
        };
        let link = |book: &SpeechProject| linked(&p, pid, book, &book.chapters[0].blocks[1]);
        let original = key(&project);
        project.chapters[0].blocks[1].match_previous = true;
        let first = key(&project);
        assert_ne!(original, first);
        project.chapters[0].blocks[1].own_ref = Some(sp::OwnRef {
            file: "old.wav".into(),
            ..Default::default()
        });
        assert_eq!(first, key(&project));
        project.settings.voice = Some("New".into());
        assert!(link(&project).is_err());
        let unavailable = key(&project);
        let mut next = project.chapters[0].blocks[0].takes[0].clone();
        next.voice = "New".into();
        next.n = 2;
        next.file = "new.wav".into();
        next.key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let left = &mut project.chapters[0].blocks[0];
        left.takes.push(next);
        left.active = Some(2);
        let linked_key = key(&project);
        assert_ne!(linked_key, unavailable);
        assert!(link(&project).is_err());
        crate::audio::wavio::write_mono_f32(&dir.join("new.wav"), &vec![0.2; SR as usize * 2], SR).unwrap();
        let reference = link(&project).unwrap();
        assert_eq!(reference.info.take, 2);
        assert_eq!(reference.info.block, "a");
        let (samples, _) = crate::audio::wavio::read_mono_f32(&reference.wav).unwrap();
        assert!((samples[100] - 0.2).abs() < 0.001);
        let left = &mut project.chapters[0].blocks[0];
        left.active = Some(1);
        assert_eq!(key(&project), unavailable);
        assert!(!current(&p, pid, &project, &project.chapters[0].blocks[1], &reference.info).unwrap());
        assert!(link(&project).is_err());
        project.chapters[0].blocks[0].active = Some(2);
        project.chapters[0].blocks[1].active = None;
        assert!(link(&project).is_ok());
    }

    #[test]
    fn an_edit_affecting_only_the_predecessor_makes_the_linked_take_stale() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            workspace: root.path().join("projects"),
            repo_root: root.path().into(),
            models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"),
        };
        let mut project = poem();
        project.settings.lang = "en".into();
        project.chapters[0].blocks[0].text = "Greet.".into();
        project.chapters[0].blocks[0].takes[0].spoken = "Greet.".into();
        project.chapters[0].blocks[1].text = "Farewell.".into();
        project.chapters[0].blocks[1].match_previous = true;
        for index in 0..2 {
            let key = block_key(&p, &project, &project.chapters[0].blocks[index]).unwrap();
            project.chapters[0].blocks[index].takes[0].key = key;
        }
        let key = super::super::keys(&p, &project)["b"].clone();
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: "greeting".into(), find: "Greet".into(), say: "Hello".into(), ..Default::default()
        });
        let b = &project.chapters[0].blocks[1];
        assert!(sp::previous_match(&project, b).is_some());
        let changed = block_key(&p, &project, b).unwrap();
        assert_ne!(key, changed);
        assert_eq!(sp::status(&project, b, &changed), "stale");
        assert_eq!(super::super::keys_cached(&p, &project)["b"], changed);
        assert_eq!(super::super::keys_for_listing(&p, &project, &[])["b"], changed);
    }

    #[test]
    fn director_match_requires_fresh_audio_and_passing_qc() {
        let root = tempfile::tempdir().unwrap();
        let p = SpeechPaths {
            workspace: root.path().join("projects"),
            repo_root: root.path().into(),
            models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"),
        };
        let pid = "matchfixture";
        let mut project = poem();
        let dir = super::super::takes_dir(&p, pid);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.wav");
        let audio = vec![0.1; SR as usize * 2];
        crate::audio::wavio::write_mono_f32(&path, &audio, SR).unwrap();
        project.chapters[0].blocks[0].takes[0].key = block_key(&p, &project, &project.chapters[0].blocks[0]).unwrap();
        let mut historical = project.clone();
        let recording = &mut historical.chapters[0].blocks[0].takes[0];
        recording.key = "old".into();
        recording.text = "Проверяем".into();
        recording.qc = Some(Check {
            text_checked: true,
            passed: true,
            words: 1,
            ..Default::default()
        });
        let usable = |book: &SpeechProject| {
            snapshot(&p, pid, book, &book.chapters[0].blocks[1], "a", 1)
                .unwrap()
                .is_some()
        };
        assert!(!usable(&historical));
        historical.chapters[0].blocks[0].direction = "new".into();
        assert!(!usable(&historical));
        let right = &project.chapters[0].blocks[1];
        let source = Previous {
            block: "a".into(),
            take: 1,
        };
        let reference = prepare(&p, pid, &project, right, &source).unwrap();
        let mut candidate = Take {
            n: 2,
            key: block_key(&p, &project, right).unwrap(),
            alignment: Some(reference.info),
            ..Default::default()
        };
        let allowed = |c: &Take| can_accept(&p, pid, &project, right, c).unwrap();
        assert!(!allowed(&candidate));
        candidate.qc = Some(Check {
            text_checked: true,
            passed: true,
            ..Default::default()
        });
        assert!(allowed(&candidate));
        candidate.qc.as_mut().unwrap().similar = Some(false);
        assert!(!allowed(&candidate));
        candidate.qc.as_mut().unwrap().similar = Some(true);
        crate::audio::wavio::write_mono_f32(&path, &vec![0.2; audio.len()], SR).unwrap();
        assert!(!allowed(&candidate));
    }
}
