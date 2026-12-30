use super::*;
use axum::body::to_bytes;
use axum::extract::FromRequest;
use axum::http::Request;
use axum::{routing::post, Router};
use tower::ServiceExt;

#[tokio::test]
async fn speech_ranges_reject_bad_json_before_dispatch() {
    for (field, value, bounds) in [
        ("seed", json!(-1), "0..=2147483647"),
        ("seed", json!(2147483648u64), "0..=2147483647"),
        ("seed", json!(u64::MAX), "0..=2147483647"),
        ("top_k", json!(0), "1..=500"),
        ("top_k", json!(1.5), "1..=500"),
        ("max_tokens", json!(-1), "0..=4096"),
        ("steps", json!(false), "1..=32"),
        ("temperature", json!("1"), "0.05..=2"),
        ("top_p", json!(1.01), "0.05..=1"),
        ("speed", json!("1"), "0.25..=4"),
    ] {
        let body = json!({"input":"Hello","model":"tts-1",(field):value});
        let error = speak_with(&HeaderMap::new(), &body, |_| async { panic!("dispatched {body}") })
            .await.err().unwrap();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(error.kind, "invalid_request_error");
        assert!(error.message.contains(field) && error.message.contains(bounds), "{}", error.message);
    }
}

#[tokio::test]
async fn speech_route_preserves_both_higgs_limits_and_rejects_drama_overflow() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let api = crate::build_router(state.clone());
    let file = root.path().join("test.wav");
    std::fs::write(&file, b"spoken").unwrap();
    let inner = Router::new()
        .route("/projects/{pid}/synth", post(|| async { Json(json!({})) }))
        .route("/projects/{pid}/export", post(move || async move { Json(json!({"path":file})) }))
        .fallback_service(api.clone());
    profile_tests::TOKEN.scope("test", crate::listening::TEST_LISTEN_API.scope(inner, async {
        for body in [
            json!({"input":"Hello","model":"drama3","max_tokens":2049}),
            json!({"input":"Hello","model":"higgs","seed":0,"temperature":0.05,"top_k":1,"top_p":0.05,"max_tokens":0,"steps":1}),
            json!({"input":"Hello","model":"tts-1","seed":2147483647,"temperature":2.0,"top_k":500,"top_p":1.0,"max_tokens":4096,"steps":32}),
        ] {
            let request = Request::post("/v1/audio/speech")
                .header(header::HOST, "127.0.0.1")
                .header(header::AUTHORIZATION, "Bearer test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())).unwrap();
            let response = api.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert!(state.jobs.list(None).await.is_empty());
            if body["model"] == "drama3" {
                assert_eq!(status, StatusCode::BAD_REQUEST);
                let error: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(error["error"]["type"], "invalid_request_error");
                let message = error["error"]["message"].as_str().unwrap();
                assert!(message.contains("max_tokens") && message.contains("2048"));
                continue;
            }
            assert_eq!(status, StatusCode::OK, "{bytes:?}");
            assert_eq!(bytes.as_ref(), b"spoken");
            assert!(std::fs::read_dir(&state.workspace).unwrap().any(|entry| {
                let pid = entry.unwrap().file_name();
                let Ok(project) = crate::speech::load(&state.workspace, pid.to_str().unwrap()) else { return false };
                let params = json!(project.settings.params);
                params["seed_mode"] == "fixed" && ["seed","temperature","top_k","top_p","max_tokens","steps"]
                    .iter().all(|key| params[*key] == body[*key])
            }));
        }
    })).await;
}

#[test]
fn bearer_authorisation_keeps_the_exact_prefix_and_openai_error_shape() {
    assert!(authorised_token(&HeaderMap::new(), None).is_ok());
    for value in [None, Some("bearer token"), Some("Bearer wrong"), Some("Bearer token ")] {
        let mut headers = HeaderMap::new();
        if let Some(value) = value {
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
        }
        let error = authorised_token(&headers, Some("token")).err().unwrap();
        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
        assert_eq!(error.kind, "invalid_request_error");
        assert_eq!(error.message, "Incorrect API key provided.");
    }
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, "Bearer token".parse().unwrap());
    assert!(authorised_token(&headers, Some("token")).is_ok());
}

#[tokio::test]
async fn speech_passes_the_same_tool_arguments_and_reads_the_returned_file_and_pcm() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("spoken.wav");
    let mut wav = b"RIFF\0\0\0\0WAVEdata".to_vec();
    wav.extend(4u32.to_le_bytes());
    wav.extend([1, 2, 3, 4]);
    std::fs::write(&path, &wav).unwrap();
    for (format, mime, expected) in [("wav", "audio/wav", wav.clone()), ("pcm", "audio/pcm", vec![1, 2, 3, 4])] {
        let file = path.clone();
        let response = speak_with(
            &HeaderMap::new(),
            &json!({"input":" Hello ","model":"tts-1","voice":"Alice","speed":2.0,"instructions":" Quietly ","response_format":format}),
            |args| async move {
                assert_eq!(
                    args,
                    json!({"text":"[rate:2.00] Hello","engine":"higgs","voice":"Alice","direction":"Quietly","format":"wav"})
                );
                Ok(json!({"done":true,"file":file}))
            },
        )
        .await
        .ok()
        .unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], mime);
        assert_eq!(to_bytes(response.into_body(), usize::MAX).await.unwrap().as_ref(), expected);
    }
    let file = path.clone();
    speak_with(
        &HeaderMap::new(),
        &json!({"input":"Hello","model":"tts-1","seed":7,"temperature":0.7,"top_k":40,"top_p":0.9,"max_tokens":800,"loudness":"podcast","response_format":"wav"}),
        |args| async move {
            assert_eq!(
                args,
                json!({"text":"Hello","engine":"higgs","format":"wav","seed":7,"temperature":0.7,"top_k":40,"top_p":0.9,"max_tokens":800,"loudness":"podcast"})
            );
            Ok(json!({"done":true,"file":file}))
        },
    )
    .await
    .ok()
    .unwrap();
    let error = speak_with(&HeaderMap::new(), &json!({"input":"Hello"}), |_| async {
        Ok(json!({"done":false}))
    })
    .await
    .err()
    .unwrap();
    assert_eq!(error.status, StatusCode::GATEWAY_TIMEOUT);
    let error = speak_with(&HeaderMap::new(), &json!({"input":"Hello"}), |_| async {
        Err("tool failed".into())
    })
    .await
    .err()
    .unwrap();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert_eq!(error.message, "tool failed");
}

async fn fake_transcription(State(st): State<AppState>, headers: HeaderMap, multipart: Multipart) -> Response {
    let workspace = st.workspace.clone();
    let mut row = Logged::default();
    let result=transcribe_with(&st,&headers,multipart,&mut row,|args|async move {
        assert_eq!(args["lang"],"ru");
        let path=std::path::Path::new(args["path"].as_str().unwrap());
        assert_eq!(path.parent(),Some(workspace.join(".uploads").as_path()));
        assert_eq!(std::fs::read(path).unwrap(),b"audio bytes");
        if args["format"]=="srt" || args["format"]=="vtt" {
            return Ok(json!({"done":true,"transcript":"subtitle text"}));
        }
        Ok(json!({"done":true,"transcript":json!({"duration":1.0,"lines":[{"text":"Hello","start":0.0,"end":1.0,"speaker":"a","words":[{"text":"Hello","start":0.0,"end":1.0}]}]}).to_string()}))
    }).await;
    match result {
        Ok(response) => response,
        Err(error) => error_response(&error),
    }
}

fn multipart_request(format: &str) -> Request<Body> {
    let body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"record.MP3\"\r\nContent-Type: audio/mpeg\r\n\r\naudio bytes\r\n\
         --b\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n RU \r\n\
         --b\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\n{format}\r\n--b--\r\n"
    );
    Request::post("/v1/audio/transcriptions")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn multipart_import_reuses_uploads_and_preserves_each_transcription_format() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let workspace = state.workspace.clone();
    let router = Router::new()
        .route("/v1/audio/transcriptions", post(fake_transcription))
        .with_state(state);
    for format in ["json", "text", "verbose_json", "srt", "vtt"] {
        let response = router.clone().oneshot(multipart_request(format)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        if format == "json" {
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"text":"Hello"}));
        } else if format == "verbose_json" {
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(value["words"][0]["word"], "Hello");
            assert_eq!(value["language"], "ru");
        } else {
            assert_eq!(
                std::str::from_utf8(&bytes).unwrap(),
                if format == "text" { "Hello" } else { "subtitle text" }
            );
        }
    }
    assert_eq!(std::fs::read_dir(workspace.join(".uploads")).unwrap().count(), 1);
    let uploaded = workspace
        .join(".uploads")
        .join(format!("{}.mp3", blake3::hash(b"audio bytes").to_hex()));
    assert_eq!(std::fs::read(uploaded).unwrap(), b"audio bytes");
}

async fn transcription_response(st: &AppState, format: &str, answer: Value) -> Response {
    let request = multipart_request(format);
    let headers = request.headers().clone();
    let multipart = Multipart::from_request(request, st).await.unwrap();
    let result = transcribe_with(st, &headers, multipart, &mut Logged::default(), |args| async move {
        let export = if matches!(format, "srt" | "vtt") { format } else { "json" };
        assert_eq!(args["format"], export);
        Ok(answer)
    })
    .await;
    result.unwrap_or_else(|error| error_response(&error))
}

pub(in crate::app) async fn check_long_transcriptions(from_export: impl Fn(&str, &str) -> Value) {
    let root = tempfile::tempdir().unwrap();
    let st = AppState::new(root.path());
    let first = "Голос \"А\" \u{1f399}\n".repeat(6_000);
    let last = "ФИНАЛ-4829";
    let expected = format!("{first} {last}");
    let json_export = json!({
        "duration": 92.5,
        "lines": [
            {"text": first, "speaker": "А", "start": 0.0, "end": 90.0, "words": []},
            {"text": last, "speaker": "Б", "start": 91.0, "end": 92.5,
             "words": [{"text": last, "start": 91.25, "end": 92.0}]}
        ]
    }).to_string();
    for format in ["json", "text", "verbose_json", "srt", "vtt"] {
        let (export, body) = match format {
            "srt" => ("srt", format!("1\n00:00:00,000 --> 00:01:30,000\n{first}\n2\n00:01:31,000 --> 00:01:32,500\n{last}\n")),
            "vtt" => ("vtt", format!("WEBVTT\n\n00:00:00.000 --> 00:01:30.000\n{first}\n00:01:31.000 --> 00:01:32.500\n{last}\n")),
            _ => ("json", json_export.clone()),
        };
        assert!(body.chars().count() > 60_000 && (80 * 1024..300 * 1024).contains(&body.len()));
        let response = transcription_response(&st, format, from_export(export, &body)).await;
        assert_eq!(response.status(), StatusCode::OK, "{format}");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        match format {
            "json" => assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"text": expected})),
            "text" => assert_eq!(bytes.as_ref(), expected.as_bytes()),
            "verbose_json" => {
                let parsed: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(parsed["text"], expected);
                assert_eq!(parsed["duration"], 92.5);
                assert_eq!(parsed["language"], "ru");
                assert_eq!(parsed["segments"][1], json!({"id": 1, "text": last, "speaker": "Б", "start": 91.0, "end": 92.5}));
                assert_eq!(parsed["words"], json!([{"word": last, "start": 91.25, "end": 92.0}]));
            }
            _ => assert_eq!(bytes.as_ref(), body.as_bytes()),
        }
    }
}

#[tokio::test]
async fn incomplete_or_invalid_transcripts_return_openai_errors_but_empty_speech_is_valid() {
    let root = tempfile::tempdir().unwrap();
    let st = AppState::new(root.path());
    for (format, answer, cause) in [
        ("srt", json!({"done": true, "transcript": "prefix", "cut": true}), "cut"),
        ("json", json!({"done": true, "transcript": "{\"lines\":[]}", "cut": true}), "cut"),
        ("vtt", json!({"done": true}), "transcript"),
        ("srt", json!({"done": true, "transcript": 42}), "transcript"),
        ("text", json!({"done": true, "transcript": "{"}), "JSON"),
        ("json", json!({"done": true, "transcript": "{}"}), "lines"),
    ] {
        let response = transcription_response(&st, format, answer).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(body["error"]["type"], "server_error");
        assert!(body["error"]["message"].as_str().unwrap().contains(cause));
    }
    let response = transcription_response(&st, "srt", json!({"done": true, "transcript": "", "cut": false})).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(to_bytes(response.into_body(), 4096).await.unwrap().is_empty());
}
