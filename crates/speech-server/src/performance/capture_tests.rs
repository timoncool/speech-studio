use super::*;
use crate::{app, speech, voices::record};
use speech::acting_api::capture::open_test;

struct Fixture {
    _root: tempfile::TempDir,
    state: AppState,
    headers: HeaderMap,
    block: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let book = speech::from_text("Private", "Private text.", "A");
        speech::save(&workspace, "book", &book).unwrap();
        let block = book.blocks().next().unwrap().id.clone();
        let mut headers = HeaderMap::new();
        headers.insert("x-speech-window", "main".parse().unwrap());
        headers.insert("x-acting-editor", "one".parse().unwrap());
        open_test(&state, &mut headers);
        Self { _root: root, state, headers, block }
    }

    fn draft(&self, storage: Storage) -> Draft {
        let access = Access::bind(&self.state, &self.headers, "book".into(), 1, self.block.clone(), None).unwrap();
        Draft::new(access, Purpose::Style, None, storage)
    }

    fn start(&self, draft: &mut Draft) -> Result<(), String> {
        draft.start(&self.state, &self.headers, draft.id(), draft.purpose,
            Input::Synthetic(vec![0.25], vec![0.5], false))
    }

    fn stop(&self, draft: &mut Draft) -> Result<AudioSlice, String> {
        draft.stop(&self.state, &self.headers, draft.id(), draft.purpose)
    }
}

async fn run(test: impl std::ops::AsyncFnOnce(Fixture)) {
    let _serial = record::CAPTURE_TEST.lock().await;
    app::RequestContext::new("window:main".into(), None).run(async {
        test(Fixture::new()).await;
    }).await;
}

#[tokio::test]
async fn legacy_isolation() {
    let _serial = record::CAPTURE_TEST.lock().await;
    record::tests::check_private_stream();
}

#[tokio::test]
async fn cancel_and_late_commands() {
    run(async |f| {
        let mut draft = f.draft(Storage::Session);
        let id = draft.id();
        assert!(record::in_use().is_none());
        f.start(&mut draft).unwrap();
        assert!(f.start(&mut draft).is_err());
        let mut headers = f.headers.clone();
        headers.insert("x-speech-window", "other".parse().unwrap());
        assert!(draft.stop(&f.state, &headers, id, Purpose::Style).is_err());
        assert!(draft.cancel(&f.state, &f.headers, id, Purpose::Line).is_err());
        draft.cancel(&f.state, &f.headers, id, Purpose::Style).unwrap();
        let mut next = f.draft(Storage::Session);
        f.start(&mut next).unwrap();
        assert!(f.start(&mut draft).is_err());
        assert!(f.stop(&mut draft).is_err());
        assert!(next.stop(&f.state, &f.headers, id, Purpose::Style).is_err());
        assert_eq!(f.stop(&mut next).unwrap().to, 2);
        assert!(f.stop(&mut next).is_err());
    }).await;
}

#[tokio::test]
async fn revoked_and_stale() {
    run(async |mut f| {
        let mut draft = f.draft(Storage::Project);
        f.start(&mut draft).unwrap();
        let old = f.headers.clone();
        open_test(&f.state, &mut f.headers);
        assert!(f.stop(&mut draft).is_err());
        assert!(draft.stop(&f.state, &old, draft.id(), Purpose::Style).is_err());
        draft.watcher.take().unwrap().await.unwrap();
        assert!(matches!(*draft.phase.lock().unwrap(), Phase::Closed));
        assert!(record::in_use().is_none());
        let mut next = f.draft(Storage::Project);
        let mut book = speech::load(&f.state.workspace, "book").unwrap();
        book.name = "Changed".into();
        speech::save(&f.state.workspace, "book", &book).unwrap();
        assert_eq!(f.start(&mut next).unwrap_err(), app::PROJECT_CHANGED);
    }).await;
}

#[tokio::test]
async fn role_reading_and_finalize_failure() {
    run(async |f| {
        let mut draft = f.draft(Storage::Parameters);
        draft.purpose = Purpose::Line;
        assert!(f.start(&mut draft).is_err());
        let mut wrong = Draft::new(Access::bind(&f.state, &f.headers, "book".into(), 1,
            f.block.clone(), Some("missing".into())).unwrap(), Purpose::Style, None, Storage::Session);
        assert!(f.start(&mut wrong).is_err());
        let book = speech::load(&f.state.workspace, "book").unwrap();
        draft.reading = Some(TextRevision { id: f.block.clone(), rev: 1,
            digest: super::super::types::digest(&book.blocks().next().unwrap().text) });
        draft.start(&f.state, &f.headers, draft.id(), Purpose::Line,
            Input::Synthetic(vec![0.1], vec![], true)).unwrap();
        assert_eq!(f.stop(&mut draft).unwrap_err(), "capture failed");
        assert!(record::in_use().is_none());
        assert!(f.start(&mut draft).is_err());
    }).await;
}

#[tokio::test]
async fn exact_consent_and_frames() {
    run(async |f| {
        for storage in [Storage::Session, Storage::Project, Storage::Parameters] {
            let mut draft = f.draft(storage);
            f.start(&mut draft).unwrap();
            let audio = f.stop(&mut draft).unwrap();
            let id = draft.id();
            let mut sample = PerformanceSample {
                id: id.to_string(), rev: 1, purpose: Purpose::Style, asset_id: None, audio,
                sample_lang: "en".into(), segments: vec![], transcript: None, quality: vec![],
                storage, consent: true, availability: Availability::Detached, reading: None,
            };
            for case in 0..8 {
                let mut bad = sample.clone();
                match case {
                    0 => bad.consent = false,
                    1 => bad.audio.to = 3,
                    2 => bad.audio.from = 2,
                    3 => bad.audio.sample_rate += 1,
                    4 => bad.rev += 1,
                    5 => bad.purpose = Purpose::Line,
                    6 => bad.audio.hash.clear(),
                    _ => bad.storage = if storage == Storage::Session { Storage::Project } else { Storage::Session },
                }
                assert!(draft.confirm(&f.state, &f.headers, id, &bad, |_, _, _| panic!()).is_err());
            }
            if storage == Storage::Parameters { sample.audio.from = 1; }
            draft.confirm(&f.state, &f.headers, id, &sample, |pcm, rate, chosen| {
                assert_eq!(pcm, &[0.25, 0.5][sample.audio.from as usize..]);
                assert_eq!((rate, chosen), (16000, storage));
                Ok(())
            }).unwrap();
            assert!(draft.confirm(&f.state, &f.headers, id, &sample, |_, _, _| panic!()).is_err());
        }
    }).await;
}
