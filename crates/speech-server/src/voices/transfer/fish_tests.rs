use super::*;
use crate::app::audio_tools::trial;
use crate::audio::wavio;
use crate::jobs::{JobKind, JobMeta, JobQueue};
use crate::voices::{ref_selection::tests::fixture, transfer};
use axum::{body::Body, routing::post, Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use std::{fs, time::Duration};

#[test]
fn fish_requires_its_own_transcript_and_mat_only_accepts_russian_timbre() {
    let (_tmp, paths) = fixture();
    let mut reviews = Reviews::default();
    let id = reviews.register(&paths, "owner", "A", "current", 4001..36000).unwrap();
    let fish = Choice { engine: FISH, mode: Mode::RefText, lang: "ru", automatic_stress: false };
    for engine in [FISH, audio8::ENGINE, models::DRAMA_TTS] {
        for mode in [Mode::RefText, Mode::Timbre] {
            let choice = Choice { engine, mode, ..fish };
            let error = reviews.trial(&paths, "owner", &id, choice, "Target", Default::default()).err().unwrap();
            assert!(error.contains("source transcript"), "{error}");
        }
    }
    reviews.edit(&paths, "owner", &id, Some(" Original ".into())).unwrap();
    reviews.with_review(&paths, "owner", &id, |review| {
        assert_eq!(reference(&review, fish, 2.0)?, (FISH, Some(" Original ")));
        assert!(reference(&review, fish, 1.0).is_err());
        assert!(reference(&review, Choice { lang: "unknown", ..fish }, 2.0).is_err());
        let mat = Choice { engine: acpp::mat3::MAT, ..fish };
        assert!(reference(&review, mat, 2.0).is_err());
        assert_eq!(reference(&review, Choice { mode: Mode::Timbre, ..mat }, 2.0)?, (mat.engine, None));
        assert!(review.modes(&paths, "ru")?.iter().all(|mode| !matches!(mode.engine, FISH | acpp::mat3::MAT)));
        Ok(())
    }).unwrap();
    assert!(reviews.resolve(&paths, "owner", &id, fish).is_err());
    assert!(engines::get(FISH).is_none());
}

#[test]
fn same_size_replacement_invalidates_transfer_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server");
    fs::write(&path, b"first").unwrap();
    let frozen = identity(&path, Some(5)).unwrap();
    assert!(identity(&path, Some(6)).is_err());
    fs::rename(&path, dir.path().join("old")).unwrap();
    fs::write(&path, b"other").unwrap();
    assert!(identity(&path, Some(5)).unwrap() != frozen);
}

#[tokio::test]
async fn queued_fish_cut_publishes_only_one_complete_native_response() {
    use futures_util::{stream, StreamExt};
    let (tmp, paths) = fixture();
    let originals = ["A.wav", "A.json", "A.txt", "A.words.json", "active.json"]
        .map(|name| (name, fs::read(tmp.path().join(name)).unwrap()));
    let queue = JobQueue::new();
    for action in ["success", "cancel", "duplicate", "late", "partial", "broken", "missing-end", "limit"] {
        let mut reviews = Reviews::default();
        let id = reviews.register(&paths, "owner", "A", "current", 4000..36000).unwrap();
        let (sent, mut seen) = tokio::sync::mpsc::channel(1);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let router = Router::new().route("/v1/tasks/batch", post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                let path = body["requests"][0]["voice_ref"]["path"].as_str().unwrap();
                let cut = wavio::read_mono_f32(Path::new(path)).unwrap();
                sent.send((body, cut)).await.unwrap();
                let mut bytes = wavio::encode_wav(&vec![0.25; 22050], 44100, 1);
                match action {
                    "partial" => { bytes.pop(); }
                    "broken" => bytes[0] = 0,
                    _ => (),
                }
                let mut result = json!({"type":"task.batch.result","index":0,"result":{"audio":STANDARD.encode(bytes)}});
                if action == "limit" {
                    result["result"]["finish_reason"] = json!("length");
                }
                let row = format!("data: {result}\n\n");
                let done = "data: {\"type\":\"task.batch.done\"}\n\n";
                let end = "data: [DONE]\n\n";
                let events = match action {
                    "duplicate" => format!("{row}{row}{done}{end}"),
                    "late" => format!("{row}{done}{end}{row}"),
                    "missing-end" => format!("{row}{done}"),
                    "cancel" => return Body::from_stream(stream::iter([Ok::<_, std::convert::Infallible>(row)])
                        .chain(stream::pending())),
                    _ => format!("{row}{done}{end}"),
                };
                Body::from(events)
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let p = paths.clone();
        let meta = JobMeta::new(JobKind::VoiceTransfer, Some("voice:transfer"));
        let (job, result) = queue.enqueue_awaitable(meta, Box::new(move |_| {
            let work = tempfile::tempdir().map_err(|e| e.to_string())?;
            let (samples, rate, source, card) = reviews.with_review(&p, "owner", &id, |review| {
                let choice = Choice { engine: FISH, mode: Mode::RefText, lang: "en", automatic_stress: false };
                let (_, source) = reference(&review, choice, 2.0)?;
                Ok((review.samples.to_vec(), review.rate, source.map(str::to_owned), review.voice.card.clone()))
            })?;
            let path = work.path().join("reference.wav");
            let params = tts_host::Params { seed: 0, seed_mode: "fixed".into(), ..Default::default() };
            let request = transfer::render::request(&path, &samples, rate, source.as_deref(), "Target", "en", &params)?;
            let audio = trial::exchange(port, &request, work.path())?;
            transfer::finish_bound(&p.voices_dir, card, "en", "Target", audio, &|_| {},
                Some(json!({"engine":FISH})), None, None, || reviews.with_review(&p, "owner", &id, |_| Ok(())))
        })).await.unwrap();
        let (body, (samples, rate)) = tokio::time::timeout(Duration::from_secs(5), seen.recv()).await.unwrap().unwrap();
        assert_eq!(samples, vec![0.2; 32000]);
        assert_eq!(rate, 16000);
        assert_eq!(body["model"], FISH);
        assert_eq!(body["requests"].as_array().unwrap().len(), 1);
        let row = &body["requests"][0];
        assert_eq!(row["text"], "Target");
        assert_eq!(row["options"], json!({"reference_text":"你好。","seed":0,"max_tokens":1200}));
        if action == "cancel" {
            queue.cancel(&job).await.unwrap();
        }
        let outcome = tokio::time::timeout(Duration::from_secs(5), result).await.unwrap().unwrap();
        server.abort();
        match action {
            "success" => {
                let preview = outcome.unwrap();
                assert_eq!(preview["rate"], 44100);
                assert_eq!(preview["duration_s"], 0.5);
                let file = transfer::preview_audio(tmp.path(), preview["id"].as_str().unwrap()).unwrap();
                let (decoded, rate) = wavio::read_mono_f32(&file).unwrap();
                assert_eq!(rate, 44100);
                assert_eq!(decoded.len(), 22050);
                assert!(decoded.iter().all(|v| (*v - 0.25).abs() < 0.0001));
            }
            "cancel" => assert_eq!(outcome.unwrap_err(), crate::jobs::CANCELLED),
            _ => assert!(outcome.is_err(), "{action}"),
        }
        assert_eq!(fs::read_dir(transfer::preview_root(tmp.path())).unwrap().count(), 1);
        for (name, bytes) in &originals {
            assert_eq!(&fs::read(tmp.path().join(name)).unwrap(), bytes);
        }
    }
}
