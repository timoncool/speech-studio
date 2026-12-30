use super::*;
use crate::speech::storage;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use serde_json::{json, Value};
use std::fs;
use tower::ServiceExt;

#[tokio::test]
async fn ordinary_http_package_never_embeds_references_or_library_files() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let paths = crate::speech::api::paths(&state);
    let router = crate::build_router(state);
    let ws = &paths.workspace;
    let dir = ws.join("book");
    for folder in [paths.voices_dir.clone(), dir.join("refs"), dir.join("takes")] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(paths.voices_dir.join("PrivateVoice.wav"), b"secret-library").unwrap();
    fs::write(paths.voices_dir.join("PrivateVoice.lab"), b"secret-sidecar").unwrap();
    fs::write(dir.join("refs/input.wav"), b"secret-reference").unwrap();
    fs::write(dir.join("takes/play.wav"), b"recorded take").unwrap();
    fs::write(dir.join("private.tmp"), b"secret-temp").unwrap();
    let mut book = sp::from_text("Book", "Public prose.", "Reader");
    book.settings.voice = Some("PrivateVoice".into());
    book.settings.pause_same_ms = 321;
    book.dictionary.push(crate::text::pron_dict::Entry {
        id: "rule".into(), find: "Public".into(), say: "public".into(),
        note: "secret-note".into(), ..Default::default()
    });
    let block = &mut book.chapters[0].blocks[0];
    let prose = r#"/реплика «солнце:/» https://example.org/a?q=1 и s:/ — введите "cd C:\Books"."#;
    block.text = prose.into();
    block.marker = "blue".into();
    block.word_notes.push(sp::WordNote {
        quote: "солнце".into(), marker: "green".into(), note: "secret-word-note".into(),
    });
    block.own_ref = Some(sp::OwnRef { file: "input.wav".into(), text: "secret-transcript".into(), whole: true });
    block.note = r"C:\secret-user\source".into();
    block.takes.push(sp::Take {
        n: 1, file: "play.wav".into(), voice: "ref:input.wav".into(), duration: 1.0,
        text: block.text.clone(), ..Default::default()
    });
    block.active = Some(1);
    block.pinned = Some(1);
    block.review = "approved".into();
    block.approved_take = Some(1);
    storage::save(ws, "book", &book).unwrap();
    let before = fs::read(dir.join("project.json")).unwrap();
    let session_id = uuid::Uuid::new_v4().to_string();
    let request = |audio: bool, revision: u64| Request::builder()
        .method("POST").uri("/projects/book/package")
        .header("host", "127.0.0.1:8797").header("content-type", "application/json")
        .header("x-speech-window", session_id.as_str()).header("x-project-rev", revision.to_string())
        .body(Body::from(json!({"audio":audio,"voices":true,"samples":true,"own_ref":true}).to_string())).unwrap();
    assert_eq!(router.clone().oneshot(request(true, 0)).await.unwrap().status(), StatusCode::CONFLICT);
    for audio in [true, false] {
        let reply = router.clone().oneshot(request(audio, 1)).await.unwrap();
        let status = reply.status();
        let body: Value = serde_json::from_slice(&to_bytes(reply.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body.as_object().unwrap().len(), 2);
        let file = dir.join("exports").join(body["file"].as_str().unwrap());
        assert_eq!(body["bytes"], file.metadata().unwrap().len());
        let mut archive = CheckedZip::package(fs::File::open(&file).unwrap()).unwrap();
        assert_eq!(archive.names().len(), 2 + usize::from(audio));
        for name in ["manifest.json", "project.json"] {
            let mut bytes = Vec::new();
            archive.copy(name, &mut bytes, None).unwrap();
            let text = String::from_utf8(bytes).unwrap();
            assert!(!text.contains(&session_id));
            for private in ["PrivateVoice", "input.wav", "secret-", "voices.zip", "private.tmp"] {
                assert!(!text.contains(private), "{name}: {private}");
            }
        }
        let (pid, voices) = unpack_reader(&paths, fs::File::open(file).unwrap()).unwrap();
        assert_ne!(pid, "book");
        assert!(voices.is_empty());
        let copy = storage::load(ws, &pid).unwrap();
        assert_eq!(copy.dictionary[0].say, "public");
        assert_eq!(copy.settings.pause_same_ms, 321);
        let line = copy.blocks().next().unwrap();
        assert_eq!(line.text, prose);
        assert_eq!(line.marker, "blue");
        assert_eq!(line.word_notes[0].marker, "green");
        assert!(line.word_notes[0].note.is_empty());
        assert!(line.own_ref.is_none());
        assert_eq!(line.takes.len(), usize::from(audio));
        assert_eq!(sp::active_approved(line), audio);
        if audio {
            assert!(line.takes[0].voice.is_empty());
            assert_eq!(line.takes[0].text, prose);
            assert_eq!(line.pinned, Some(1));
            assert_eq!(fs::read(ws.join(pid).join("takes/play.wav")).unwrap(), b"recorded take");
        }
    }
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), before);
    assert_eq!(fs::read(dir.join("refs/input.wav")).unwrap(), b"secret-reference");
}

#[test]
fn service_paths_are_rejected_without_filtering_authored_text() {
    let mut book = sp::from_text("Book", "Prose", "Reader");
    book.chapters[0].blocks[0].text = r"/реплика https://example.org C:\Books".into();
    book.chapters[0].blocks[0].takes.push(sp::Take {
        voice: r"ref:C:\private\reference.wav".into(), ..Default::default()
    });
    sharing::redact(&mut book, true);
    assert!(book.chapters[0].blocks[0].takes[0].voice.is_empty());
    sharing::check_paths(&book).unwrap();
    for path in [r"C:\private\file", "D:/private/file", "/home/private", r"\\host\private", "file:///secret"] {
        book.chapters[0].blocks[0].takes[0].source = path.into();
        assert!(sharing::check_paths(&book).is_err());
        book.chapters[0].blocks[0].takes[0].source.clear();
        book.chapters[0].id = path.into();
        assert!(sharing::check_paths(&book).is_err());
        book.chapters[0].id = "chapter".into();
    }
}

#[test]
fn sharing_keeps_detached_history_without_sample_or_local_identity() {
    let root = tempfile::tempdir().unwrap();
    let paths = tests::paths(root.path());
    let ws = &paths.workspace;
    let (book, wav, _) = storage::performance_tests::recording(ws, "book");
    let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
    fs::create_dir(ws.join("book/takes")).unwrap();
    fs::write(ws.join("book/takes/one.wav"), b"history").unwrap();
    storage::with_writer(ws, "book", 1, |_| storage::save_samples(ws, "book", &book, &[(sample, &wav)])).unwrap();
    for audio in [false, true] {
        let (name, _) = sharing::pack(&paths, "book", audio, None).unwrap();
        let file = ws.join("book/exports").join(name);
        let archive = CheckedZip::package(fs::File::open(&file).unwrap()).unwrap();
        assert_eq!(archive.names().len(), 2 + usize::from(audio));
        let (pid, _) = unpack_reader(&paths, fs::File::open(file).unwrap()).unwrap();
        let copy = storage::load(ws, &pid).unwrap();
        let doc = copy.performance.as_ref().unwrap();
        let detached = &doc.samples.as_ref().unwrap()[0];
        assert!(!detached.consent && detached.transcript.is_none() && detached.asset_id.is_none());
        assert_eq!(copy.blocks().next().unwrap().takes.len(), usize::from(audio));
        if audio {
            let (entry, plan) = copy.acting_history("b17", 1).unwrap();
            assert!(!entry.reproducible);
            assert_eq!(plan.snapshot.voice_fingerprint, "0".repeat(64));
            assert_eq!(copy.reading_revisions, book.reading_revisions);
            assert!(sp::active_approved(copy.blocks().next().unwrap()));
        }
    }
}
