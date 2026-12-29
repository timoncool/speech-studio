use super::*;
use crate::audio::media::acting_process::{content_digest, temporary_flac};
use crate::speech::storage;
use std::{cell::Cell, fs};

#[tokio::test]
async fn ticket_spends_one_nonpersistent_probe_even_on_failure() {
    let queue = crate::jobs::JobQueue::new();
    let mut ticket = Ticket {
        actor: crate::app::current_actor(),
        job: Some((JobMeta::probe(Some("book")), Box::new(|_| {
            assert!(crate::jobs::current().unwrap().probe);
            Err("no evidence".into())
        }))),
    };
    let (meta, job) = ticket.spend().unwrap();
    assert!(meta.store.is_none());
    assert!(ticket.spend().is_err());
    let (_, done) = queue.enqueue_awaitable(meta, job).await.unwrap();
    assert_eq!(done.await.unwrap().unwrap_err(), "no evidence");
    assert!(ticket.spend().is_err());
}

#[test]
fn candidate_copy_cancellation_replacement_and_publication() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let target = dir.join("candidate.flac");
    let active = dir.join("active.flac");
    fs::write(&active, b"prior").unwrap();
    let paths = SpeechPaths {
        repo_root: dir.into(), workspace: dir.join("workspace"),
        models_root: dir.join("models"), voices_dir: dir.join("voices"),
    };
    let mut project = SpeechProject::default();
    project.settings.qc.heuristics = vec!["clipping".into()];
    project.settings.qc.similarity = false;
    let block = Block { text: "hello".into(), ..Default::default() };
    let take = Take {
        source: "managed".into(), text: block.text.clone(), spoken_text: Some(block.text.clone()),
        spoken_lang: Some("en".into()), duration: 1.0, ..Default::default()
    };
    let (audio, qc) = qc_shared::check_candidate(
        &paths, &project, &block, &take, &vec![0.25; SR as usize], &|| Ok(()),
        |_, _| Ok(Some(crate::app::recognition::Heard {
            text: "hello".into(),
            words: vec![crate::voices::ref_pick::Word { word: "hello".into(), start: 0.1, end: 0.8 }],
        })),
        |_, samples| Ok(vec![0.9; samples.len().div_ceil(crate::engines::vad::FRAME)]),
        |_, _| Ok(None), |_, _| unreachable!(),
    ).unwrap();
    assert!(qc.text_checked && !qc.timed.is_empty());
    let initial_files = fs::read_dir(dir).unwrap().count();
    let stage = || attestation::stage(&audio, dir, &|| Ok(())).unwrap();
    assert!(attestation::stage(&audio, dir, &|| Err("cancelled".into())).is_err());
    let interrupted = Cell::new(false);
    let result = attestation::stage(&audio, dir, &|| {
        if fs::read_dir(dir).unwrap().count() > initial_files {
            interrupted.set(true);
            return Err("cancelled".into());
        }
        Ok(())
    });
    assert!(result.is_err() && interrupted.get());
    assert_eq!(fs::read_dir(dir).unwrap().count(), initial_files);

    let (staged, digest) = stage();
    let len = staged.as_file().metadata().unwrap().len();
    fs::write(staged.path(), vec![0; len as usize]).unwrap();
    assert!(attestation::commit(staged, &target, digest, &|| Ok(()), || panic!("changed")).is_err());
    assert!(!target.exists());

    let (staged, digest) = stage();
    assert!(attestation::commit(staged, &target, digest, &|| {
        if target.exists() { Err("cancelled".into()) } else { Ok(()) }
    }, || panic!("cancelled")).is_err());
    assert!(!target.exists());

    let (staged, digest) = stage();
    assert!(attestation::commit(staged, &target, digest, &|| Ok(()), || Err("save refused".into())).is_err());
    assert!(!target.exists());

    let (staged, digest) = stage();
    attestation::commit(staged, &target, digest, &|| Ok(()), || Ok(())).unwrap();
    let (next, _) = stage();
    assert!(attestation::commit(next, &target, digest, &|| Ok(()), || panic!("collision")).is_err());
    assert_eq!(content_digest(&target, || Ok(())).unwrap(), digest);
    assert_eq!(fs::read(&active).unwrap(), b"prior");
    assert_eq!(fs::read(&target).unwrap(), fs::read(audio.path()).unwrap());

    let mut bytes = fs::read(audio.path()).unwrap();
    bytes[8] ^= 1;
    fs::write(audio.path(), bytes).unwrap();
    assert!(attestation::stage(&audio, dir, &|| Ok(())).is_err());
    assert_eq!(content_digest(&target, || Ok(())).unwrap(), digest);
}

#[test]
fn external_revision_refuses_commit_and_preserves_later_take() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let pid = "book";
    let mut book = sp::from_text("book", "Hello", "reader");
    crate::speech::save(&workspace, pid, &book).unwrap();
    let dir = workspace.join(pid);
    let revision = crate::app::project_revision_at(&dir).unwrap();
    let block = &mut book.chapters[0].blocks[0];
    block.active = Some(1);
    block.takes.push(Take { n: 1, file: "later.flac".into(), text: block.text.clone(), ..Default::default() });
    crate::speech::save(&workspace, pid, &book).unwrap();
    let file = crate::speech::project_path(&workspace, pid);
    let before = fs::read(&file).unwrap();
    let audio = temporary_flac(&vec![0.25; SR as usize], SR, &|| Ok(())).unwrap();
    let takes = dir.join("takes");
    fs::create_dir_all(&takes).unwrap();
    let later = takes.join("later.flac");
    fs::copy(audio.path(), &later).unwrap();
    let target = takes.join("candidate.flac");
    let (staged, digest) = attestation::stage(&audio, &takes, &|| Ok(())).unwrap();
    let result = storage::with_writer(&workspace, pid, revision, |_| {
        attestation::commit(staged, &target, digest, &|| Ok(()), || panic!("stale revision"))
    });
    assert!(result.is_err());
    assert_eq!(fs::read(file).unwrap(), before);
    assert_eq!(fs::read(later).unwrap(), fs::read(audio.path()).unwrap());
    assert!(!target.exists());
    let saved = crate::speech::load(&workspace, pid).unwrap();
    assert_eq!(saved.chapters[0].blocks[0].active, Some(1));
}
