use super::*;
use axum::body::{to_bytes, Body, Bytes};
use axum::http::{header, Request};
use std::fs;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use tower::ServiceExt;

const NAME: &str = "Глава 1.wav";
const REV: &str = "x-speech-render-revision";
const LOCAL: &str = "http://localhost:5173";

struct Studio {
    _root: tempfile::TempDir,
    state: AppState,
    app: axum::Router,
    path: PathBuf,
    url: String,
}

impl Studio {
    fn new(data: &[u8]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let app = crate::build_router(state.clone());
        crate::speech::save(&state.workspace, "book1", &sp::from_text("Book", "Page.", "N")).unwrap();
        let exports = state.workspace.join("book1/exports");
        fs::create_dir_all(&exports).unwrap();
        let path = exports.join(NAME);
        fs::write(&path, data).unwrap();
        let encoded = percent_encoding::utf8_percent_encode(NAME, percent_encoding::NON_ALPHANUMERIC);
        let url = format!("/projects/book1/exports/{encoded}");
        Self { _root: root, state, app, path, url }
    }

    async fn send(&self, method: &str, url: &str, extra: &[(&str, &str)]) -> Response {
        let mut request = Request::builder().method(method).uri(url).header(header::HOST, "127.0.0.1:8797");
        for &(name, value) in extra {
            request = request.header(name, value);
        }
        self.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
    }

    async fn probe(&self) -> String {
        let response = self.send("HEAD", &format!("{}?render_probe=1", self.url), &[("origin", LOCAL)]).await;
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
        assert_eq!(headers[header::CONTENT_LENGTH], self.path.metadata().unwrap().len().to_string());
        assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("audio/"));
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], LOCAL);
        assert!(headers[header::ACCESS_CONTROL_EXPOSE_HEADERS].to_str().unwrap().contains(REV));
        let revision = headers[REV].to_str().unwrap().to_string();
        assert_eq!(revision.len(), 64);
        assert!(bytes(response).await.is_empty());
        revision
    }
}

async fn bytes(response: Response) -> Bytes {
    to_bytes(response.into_body(), usize::MAX).await.unwrap()
}

#[tokio::test]
async fn probe_and_download() {
    let studio = Studio::new(b"RIFF1234");
    let revision = studio.probe().await;
    assert_eq!(studio.probe().await, revision);
    let denied = studio.send("HEAD", &format!("{}?render_probe=1", studio.url), &[("origin", "https://example.org")]).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(!denied.headers().contains_key(REV));
    let url = format!("{}?render_rev={revision}", studio.url);
    let checked = studio.send("HEAD", &url, &[]).await;
    assert_eq!(checked.headers()[REV], revision);
    assert!(bytes(checked).await.is_empty());
    let full = studio.send("GET", &url, &[]).await;
    assert_eq!(full.status(), StatusCode::OK);
    assert_eq!(&bytes(full).await[..], b"RIFF1234");
    for extra in [vec![], vec![("x-speech-agent", "1")]] {
        let old = studio.send("GET", &studio.url, &extra).await;
        assert_eq!(old.status(), StatusCode::OK);
        assert!(!old.headers().contains_key(REV));
        assert!(old.headers()[header::CONTENT_DISPOSITION].to_str().unwrap().contains("filename*=UTF-8''%D0"));
        assert_eq!(&bytes(old).await[..], b"RIFF1234");
    }
    fs::write(studio.path.with_file_name("old.recipe.json"), b"{}").unwrap();
    let recipe = "/projects/book1/exports/old.recipe.json";
    assert_eq!(&bytes(studio.send("GET", recipe, &[]).await).await[..], b"{}");
    assert_eq!(studio.send("HEAD", &format!("{recipe}?render_probe=1"), &[]).await.status(), StatusCode::BAD_REQUEST);
    fs::write(&studio.path, b"PKprivate").unwrap();
    let private = studio.send("GET", &url, &[("x-speech-agent", "1")]).await;
    assert_eq!(private.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn malformed_or_ambiguous() {
    let studio = Studio::new(b"audio");
    for query in ["render_probe=", "render_probe=2", "render_rev=", "render_rev=bad", "render_probe=1&render_rev=",
        "render_probe=1&render_probe=1", "render_rev=x&render_rev=x", "render_probe=1&path=other.wav", "path=../x"] {
        let response = studio.send("HEAD", &format!("{}?{query}", studio.url), &[]).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    assert_eq!(studio.send("GET", &format!("{}?render_probe=1", studio.url), &[]).await.status(), StatusCode::BAD_REQUEST);
    fs::hard_link(&studio.path, studio.path.with_file_name("link.wav")).unwrap();
    let link = studio.send("HEAD", "/projects/book1/exports/link.wav?render_probe=1", &[]).await;
    assert_eq!(link.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(!link.headers().contains_key(REV));
}

#[tokio::test]
async fn nested_identity() {
    let studio = Studio::new(b"RIFF0000");
    let root = studio.probe().await;
    let folder = studio.path.with_file_name("Set");
    fs::create_dir(&folder).unwrap();
    fs::copy(&studio.path, folder.join(NAME)).unwrap();
    let id = crate::speech::naming::export_id(&["Set".into(), NAME.into()]).unwrap();
    let url = format!("/projects/book1/exports/{id}");
    let head = studio.send("HEAD", &format!("{url}?render_probe=1"), &[]).await;
    assert_eq!(head.status(), StatusCode::OK);
    let revision = head.headers()[REV].to_str().unwrap();
    assert_ne!(revision, root);
    let part = studio.send("GET", &format!("{url}?render_rev={revision}"), &[("range", "bytes=1-3")]).await;
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(&bytes(part).await[..], b"IFF");
    let wrong = studio.send("GET", &format!("{url}?render_rev={root}"), &[]).await;
    assert_eq!(wrong.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn ranges_without_rescans() {
    let data: Vec<_> = (0..800000).map(|i| (i % 251) as u8).collect();
    let studio = Studio::new(&data);
    fs::write(studio.path.with_file_name("second.wav"), &data).unwrap();
    let scans = Arc::new(AtomicUsize::new(0));
    render_version::SCANS.scope(scans.clone(), async {
        let listing = studio.send("GET", "/renders", &[]).await;
        let list: Value = serde_json::from_slice(&bytes(listing).await).unwrap();
        assert_eq!(list["renders"].as_array().unwrap().len(), 2);
        assert_eq!(scans.load(Ordering::Relaxed), 0);
        let revision = studio.probe().await;
        let url = format!("{}?render_rev={revision}", studio.url);
        for (range, start, end) in [
            ("bytes=262142-262145", 262142, 262146), ("bytes=400000-400003", 400000, 400004),
            ("bytes=799990-", 799990, 800000), ("bytes=-4", 799996, 800000),
        ] {
            let response = studio.send("GET", &url, &[("range", range)]).await;
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(response.headers()[REV], revision);
            assert_eq!(response.headers()[header::CONTENT_RANGE], format!("bytes {start}-{}/800000", end - 1));
            assert_eq!(response.headers()[header::CONTENT_LENGTH], (end - start).to_string());
            assert_eq!(&bytes(response).await[..], &data[start..end]);
        }
        let bad = studio.send("GET", &url, &[("range", "bytes=800000-")]).await;
        assert_eq!(bad.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(bad.headers()[header::CONTENT_RANGE], "bytes */800000");
        assert_eq!(scans.load(Ordering::Relaxed), 1);
    }).await;
}

#[tokio::test]
async fn replacement_and_loss() {
    let original = vec![1; 700000];
    let studio = Studio::new(&original);
    let revision = studio.probe().await;
    let url = format!("{}?render_rev={revision}", studio.url);
    let other = studio.state.workspace.join("book2/exports");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join(NAME), &original).unwrap();
    fs::write(studio.path.with_file_name("other.wav"), &original).unwrap();
    for foreign in [url.replace("book1", "book2"), format!("/projects/book1/exports/other.wav?render_rev={revision}")] {
        assert_eq!(studio.send("GET", &foreign, &[]).await.status(), StatusCode::CONFLICT);
    }
    let time = studio.path.metadata().unwrap().modified().unwrap();
    fs::rename(&studio.path, studio.path.with_file_name("previous.wav")).unwrap();
    let mut changed = original.clone();
    changed[350000] = 2;
    fs::write(&studio.path, &changed).unwrap();
    fs::File::options().write(true).open(&studio.path).unwrap().set_modified(time).unwrap();
    assert_eq!(studio.path.metadata().unwrap().modified().unwrap(), time);
    let stale = studio.send("GET", &url, &[("range", "bytes=0-1")]).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(serde_json::from_slice::<Value>(&bytes(stale).await).unwrap()["error"], "render_changed");
    assert_eq!(studio.send("HEAD", &url, &[]).await.status(), StatusCode::CONFLICT);
    let current = studio.probe().await;
    assert_ne!(current, revision);
    fs::write(&studio.path, original).unwrap();
    fs::File::options().write(true).open(&studio.path).unwrap().set_modified(time).unwrap();
    let stale = studio.send("GET", &format!("{}?render_rev={current}", studio.url), &[("range", "bytes=350000-350001")]).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(studio.probe().await, revision);
    fs::remove_file(&studio.path).unwrap();
    for method in ["HEAD", "GET"] {
        assert_eq!(studio.send(method, &url, &[]).await.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn saved_nested_playback_url_rejects_replacement_after_fresh_probe() {
    let studio = Studio::new(b"RIFF0000WAVEoriginal");
    let folder = studio.path.with_file_name("Set");
    fs::create_dir(&folder).unwrap();
    let path = folder.join(NAME);
    fs::rename(&studio.path, &path).unwrap();
    let listed = studio.send("GET", "/renders", &[]).await;
    let list: Value = serde_json::from_slice(&bytes(listed).await).unwrap();
    let render = &list["renders"][0];
    let id = render["file"].as_str().unwrap();
    let encoded = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
    let url = format!("/projects/{}/exports/{encoded}", render["pid"].as_str().unwrap());
    let probe = format!("{url}?render_probe=1");
    let before = studio.send("HEAD", &probe, &[]).await;
    assert_eq!(before.status(), StatusCode::OK);
    let saved = before.headers()[REV].to_str().unwrap();
    let playback = format!("{url}?render_rev={saved}");

    let time = path.metadata().unwrap().modified().unwrap();
    fs::rename(&path, studio._root.path().join("previous.wav")).unwrap();
    fs::write(&path, b"RIFF0000WAVEforeign!").unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
    let after = studio.send("HEAD", &probe, &[]).await;
    assert_eq!(after.status(), StatusCode::OK);
    assert_eq!(before.headers()[header::CONTENT_LENGTH], after.headers()[header::CONTENT_LENGTH]);
    assert_ne!(after.headers()[REV], saved);
    assert_eq!(studio.send("HEAD", &playback, &[]).await.status(), StatusCode::CONFLICT);
    for extra in [vec![], vec![("range", "bytes=12-19")], vec![("range", "bytes=12-19"), ("x-speech-agent", "1")]] {
        let stale = studio.send("GET", &playback, &extra).await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert!(!stale.headers().contains_key(REV));
        assert!(!stale.headers().contains_key(header::CONTENT_RANGE));
        assert_eq!(stale.headers()[header::CACHE_CONTROL], "no-store");
        let body = bytes(stale).await;
        assert!(!body.windows(8).any(|window| window == b"foreign!"));
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["error"], "render_changed");
    }
    let current = format!("{url}?render_rev={}", after.headers()[REV].to_str().unwrap());
    let fresh = studio.send("GET", &current, &[("range", "bytes=12-19")]).await;
    assert_eq!(fresh.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(&bytes(fresh).await[..], b"foreign!");
}

#[tokio::test]
async fn mutation_during_stream() {
    let data = vec![1; 700000];
    let studio = Studio::new(&data);
    let url = format!("{}?render_rev={}", studio.url, studio.probe().await);
    let response = studio.send("GET", &url, &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let renamed = studio.path.with_file_name("moved.wav");
    #[cfg(windows)]
    {
        assert!(fs::rename(&studio.path, &renamed).is_err());
        assert!(fs::write(&studio.path, vec![2; data.len()]).is_err());
        assert_eq!(&bytes(response).await[..], data.as_slice());
    }
    #[cfg(unix)]
    {
        fs::rename(&studio.path, &renamed).unwrap();
        fs::write(&studio.path, vec![2; data.len()]).unwrap();
        assert_eq!(&bytes(response).await[..], data.as_slice());
        fs::write(&studio.path, &data).unwrap();
        let response = studio.send("GET", &url, &[]).await;
        fs::write(&studio.path, vec![3; data.len()]).unwrap();
        assert!(to_bytes(response.into_body(), usize::MAX).await.is_err());
        fs::write(&studio.path, &data).unwrap();
    }
    let cancelled = studio.send("GET", &url, &[]).await;
    assert_eq!(cancelled.status(), StatusCode::OK);
    drop(cancelled);
    fs::write(&studio.path, b"released").unwrap();
}

#[tokio::test]
async fn pending_import() {
    use crate::voices::checked_zip::{inject_failure, private_stage};
    let studio = Studio::new(b"audio");
    let mut paths = paths(&studio.state);
    paths.voices_dir = paths.repo_root.join("test-voices");
    let stage = private_stage(Some(&paths.workspace)).unwrap();
    let project = stage.path().join("book2");
    fs::create_dir_all(project.join("exports")).unwrap();
    fs::write(project.join("project.json"), serde_json::to_vec(&sp::from_text("Hidden", "Page.", "N")).unwrap()).unwrap();
    fs::write(project.join("exports/test.wav"), b"audio").unwrap();
    inject_failure("project-dir");
    let error = crate::speech::archive_import::coordinate(&paths, "book2", stage, None, |_| Ok(())).unwrap_err();
    assert!(error.contains("project-dir"), "{error}");
    let url = "/projects/book2/exports/test.wav";
    assert_eq!(studio.send("HEAD", &format!("{url}?render_probe=1"), &[]).await.status(), StatusCode::LOCKED);
    for uri in [url.to_owned(), format!("{url}?render_rev={}", "0".repeat(64)), "/projects/book2/exports".to_owned()] {
        let response = studio.send("GET", &uri, &[]).await;
        assert_eq!(response.status(), StatusCode::LOCKED);
        assert_eq!(serde_json::from_slice::<Value>(&bytes(response).await).unwrap()["error"], "import_pending");
    }
    let list: Value = serde_json::from_slice(&bytes(studio.send("GET", "/renders", &[]).await).await).unwrap();
    assert_eq!(list["renders"].as_array().unwrap().len(), 1);
    assert_eq!(list["renders"][0]["pid"], "book1");
}
