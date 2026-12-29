use super::{capture::Access, lease::Ticket, *};
use crate::performance::types::Storage;
use serde::Deserialize;

mod style_measure;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Measure {
    request_id: String,
    role_id: Option<String>,
    source: Source,
    from: u32,
    to: u32,
    include_pitch: bool,
    save_parameters: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, untagged)]
enum Source {
    Sample { sample_id: String, rev: u32, storage: Storage },
    Take { take: u32 },
}

fn failure(error: &str) -> Response {
    match error {
        "acting_forbidden" => denied(),
        "request_conflict" => app::refuse(StatusCode::CONFLICT, "request_conflict", "style"),
        "bad_request" => app::refuse(StatusCode::BAD_REQUEST, "bad_request", "style"),
        e if e.starts_with(app::PROJECT_CHANGED) => changed(),
        _ => app::refuse(StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "style"),
    }
}

pub(crate) async fn measure(
    State(state): State<AppState>, Path((pid, block)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, request: Request,
) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let bad = || failure("bad_request");
    let revision = expected.ok_or_else(bad)?;
    if !headers.get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next()).is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(bad());
    }
    let bytes = axum::body::to_bytes(body, 4096).await.map_err(|_| bad())?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') { return Err(bad()); }
    let action: Measure = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    let request_id = Uuid::parse_str(&action.request_id).map_err(|_| bad())?;
    if request_id.is_nil() || request_id.to_string() != action.request_id || action.from >= action.to {
        return Err(bad());
    }
    let access = Access::bind(&state, &headers, pid, revision, block, action.role_id.clone())
        .map_err(|e| failure(&e))?;
    let ticket = Ticket::begin(&state, owner, nonce, revision, "performance/style", request_id, &bytes)
        .map_err(failure)?.ok_or_else(|| failure("request_conflict"))?;
    // Dropping the HTTP future must stop the blocking analysis as well.
    let (sender, _receiver) = tokio::sync::oneshot::channel::<()>();
    let include_pitch = action.include_pitch;
    let report = app::joined(tokio::task::spawn_blocking(app::carry(move || {
        style_measure::run(&state, &headers, &access, revision, &ticket, action, || sender.is_closed())
    })).await)?.map_err(|e| failure(&e))?;
    let mut body = json!(report);
    body["include_pitch"] = json!(include_pitch);
    let mut response = Json(body).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech;
    use crate::performance::features;
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;

    fn fixture() -> (tempfile::TempDir, AppState, HeaderMap, String) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let mut book = speech::from_text("Private", "Secret text.", "A");
        let block = &mut book.chapters[0].blocks[0];
        let id = block.id.clone();
        block.active = Some(1);
        block.approved_take = Some(1);
        block.review = "approved".into();
        block.takes.push(speech::project::Take {
            n: 1, file: "one.wav".into(), spoken_lang: Some("ru".into()),
            text: block.text.clone(), duration: 1.5, ..Default::default()
        });
        speech::save(&workspace, "book", &book).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-speech-window", "main".parse().unwrap());
        headers.insert("x-acting-editor", "one".parse().unwrap());
        capture::open_test(&state, &mut headers);
        (root, state, headers, id)
    }

    fn sample_request(id: Uuid, storage: Storage) -> Value {
        json!({
            "request_id":Uuid::new_v4().to_string(),
            "source":{"sample_id":id.to_string(),"rev":1,"storage":storage},
            "from":200,"to":16000,"include_pitch":true,"save_parameters":storage != Storage::Session
        })
    }

    #[tokio::test]
    async fn retention_and_revocation() {
        let _serial = crate::voices::record::CAPTURE_TEST.lock().await;
        app::RequestContext::new("window:main".into(), None).run(async {
            for mode in ["parameters", "project", "session", "revoked", "stale", "cancel"] {
                let (_root, state, headers, block) = fixture();
                let storage = match mode {
                    "project" => Storage::Project,
                    "session" => Storage::Session,
                    _ => Storage::Parameters,
                };
                let bind = |revision| Access::bind(&state, &headers, "book".into(), revision, block.clone(), None).unwrap();
                let captures = &state.acting_leases.captures;
                let id = captures.style_signal(&state, &headers, bind(1), storage);
                let revision = if storage == Storage::Project { 2 } else { 1 };
                let access = bind(revision);
                let (owner, nonce) = credentials(&headers, "book".into()).unwrap();
                let nonce = nonce.unwrap();
                let run = |body: Value, check: &dyn Fn() -> bool| {
                    let ticket = Ticket::begin(&state, owner.clone(), nonce, revision, "performance/style",
                        Uuid::new_v4(), body.to_string().as_bytes()).unwrap().unwrap();
                    style_measure::run(&state, &headers, &access, revision, &ticket,
                        serde_json::from_value(body).unwrap(), check)
                };
                let mut wrong = sample_request(id, storage);
                wrong["source"]["rev"] = json!(2);
                assert!(run(wrong, &|| false).is_err());
                let once = std::cell::Cell::new(false);
                let result = run(sample_request(id, storage), &|| {
                    if !once.replace(true) {
                        match mode {
                            "revoked" => state.acting_leases.close(&owner, nonce).unwrap(),
                            "stale" => speech::edit(&state.workspace, "book", |b| b.name = "Changed".into()).unwrap(),
                            _ => (),
                        }
                    }
                    mode == "cancel"
                });
                let book = speech::load(&state.workspace, "book").unwrap();
                let line = book.blocks().next().unwrap();
                assert_eq!((line.active, line.approved_take), (Some(1), Some(1)));
                let waves = std::fs::read_dir(state.workspace.join("book")).unwrap()
                    .filter(|entry| entry.as_ref().unwrap().path().extension().is_some_and(|e| e == "wav")).count();
                assert_eq!(waves, usize::from(storage == Storage::Project));
                if matches!(mode, "revoked" | "stale" | "cancel") {
                    assert!(once.get() && result.is_err(), "{mode}");
                    assert!(book.performance.is_none());
                } else {
                    let report = result.unwrap();
                    assert!(report.features.contains_key("span_st"));
                    if storage == Storage::Session {
                        assert!(book.performance.is_none());
                    } else {
                        let doc = book.performance.as_ref().unwrap();
                        let style = &doc.styles.as_ref().unwrap()[0];
                        assert_eq!(style.id, id.to_string());
                        assert_eq!(style.analyzer_version, features::VERSION);
                        assert_eq!(style.features.keys().collect::<Vec<_>>(), report.features.keys().collect::<Vec<_>>());
                        assert_eq!(doc.samples.as_ref().unwrap()[0].storage, storage);
                    }
                }
                if matches!(mode, "session" | "cancel") {
                    assert!(run(sample_request(id, storage), &|| false).is_err());
                }
            }
        }).await;
    }

    #[tokio::test]
    async fn native_take_private_route() {
        if !crate::mcp::isolated_test("speech::acting_api::line::tests::native_take_private_route") { return; }
        let (_root, state, headers, block) = app::RequestContext::new("window:main".into(), None)
            .run(async { fixture() }).await;
        let dir = speech::jobs::takes_dir(&speech::api::paths(&state), "book");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.wav");
        let mut pcm = vec![0.0; 66150];
        for (i, s) in pcm[22050..].iter_mut().enumerate() {
            let gain = if i < 22050 { 0.04 } else { 0.4 };
            *s = gain * (i as f32 * std::f32::consts::TAU * 220.0 / 44100.0).sin();
        }
        crate::audio::wavio::write_mono_f32(&file, &pcm, 44100).unwrap();
        let before = std::fs::read(&file).unwrap();
        let api = crate::build_router(state.clone());
        let send = |value: Value| {
            let mut req = AppState::author_performance_request(8797, "book", "one",
                Some(headers[NONCE].to_str().unwrap()), Some(1), false).unwrap();
            *req.uri_mut() = format!("/projects/book/blocks/{block}/performance/style").parse().unwrap();
            *req.method_mut() = axum::http::Method::POST;
            req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
            *req.body_mut() = Body::from(value.to_string());
            api.clone().oneshot(req)
        };
        let body = json!({"request_id":Uuid::new_v4().to_string(),"source":{"take":1},
            "from":22050,"to":66150,"include_pitch":true,"save_parameters":false});
        let mut invalid = body.clone();
        invalid["path"] = json!("one.wav");
        assert_eq!(send(invalid).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let response = send(body).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        let contrast = report["features"]["contrast_db"]["low"].as_f64().unwrap();
        let expected = features::analyze_rhythm(&pcm[22050..], 44100).unwrap().contrast_db.unwrap();
        assert!((contrast - expected).abs() < 0.01 && contrast > 18.0);
        let mut levelled = pcm[22050..].to_vec();
        for value in &mut levelled[..22050] { *value *= 10.0; }
        for negative in [&pcm[44100..], levelled.as_slice()] {
            assert!(features::analyze_rhythm(negative, 44100).unwrap().contrast_db.unwrap() < 1.0);
        }
        assert_eq!(report["version"], features::VERSION);
        for secret in ["hz", "frames", "pcm", "one.wav", "Secret", "transcript", "contour"] {
            assert!(!report.to_string().contains(secret));
        }
        assert_eq!(std::fs::read(file).unwrap(), before);
    }
}
