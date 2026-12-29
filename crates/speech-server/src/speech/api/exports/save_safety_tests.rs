use super::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use axum::Router;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

type Pick = Box<dyn Fn(Option<&str>) -> Option<PathBuf> + Send + Sync>;
type Fault = Arc<dyn Fn(&Path, &mut fs::File) -> io::Result<()> + Send + Sync>;
tokio::task_local! {
    pub(super) static PICK: Pick;
}
tokio::task_local! {
    pub(super) static FAULT: Fault;
}

fn choice(expected: Option<&'static str>, path: Option<PathBuf>) -> Pick {
    Box::new(move |name| {
        assert_eq!(name, expected);
        path.clone()
    })
}

struct Studio {
    root: tempfile::TempDir,
    app: Router,
    project: PathBuf,
    output: PathBuf,
}

impl Studio {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let project = state.workspace.join("audio");
        let output = root.path().join("Мои копии");
        fs::create_dir(&output).unwrap();
        let origin = root.path().join("Запись оригинал.wav");
        fs::write(&origin, b"original").unwrap();
        let recording = crate::listening::ListenProject::new("Test", "source.wav", origin.to_str().unwrap());
        crate::listening::save(&state.workspace, "audio", &recording).unwrap();
        fs::write(project.join("source.wav"), b"recording").unwrap();
        fs::create_dir_all(project.join("exports")).unwrap();
        fs::write(project.join("exports/edit.wav"), b"RIFFedited").unwrap();
        let speech = sp::from_text("Book", "Page.", "Narrator");
        crate::speech::save(&state.workspace, "book", &speech).unwrap();
        fs::create_dir_all(state.workspace.join("book/exports")).unwrap();
        fs::write(state.workspace.join("book/exports/text.txt"), b"chapter").unwrap();
        fs::write(output.join("saved.wav"), b"previous").unwrap();
        Self { root, app: crate::build_router(state), project, output }
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/projects/{path}"))
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    fn contents(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn collect(dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    collect(&path, files);
                } else if kind.is_symlink() {
                    files.insert(path.clone(), fs::read_link(path).unwrap().as_os_str().as_encoded_bytes().to_vec());
                } else {
                    files.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        collect(self.project.parent().unwrap(), &mut files);
        collect(&self.output, &mut files);
        let origin = self.root.path().join("Запись оригинал.wav");
        files.insert(origin.clone(), fs::read(origin).unwrap());
        files
    }

    async fn refused(&self, path: &str, body: Value, error: &str) -> Value {
        let before = self.contents();
        let (status, reply) = self.send("POST", path, body).await;
        assert_eq!(before, self.contents(), "{status}: {reply}");
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["error"], error, "{reply}");
        assert!(reply["detail"].as_str().is_some_and(|s| !s.is_empty()), "{reply}");
        reply
    }
}

#[tokio::test]
async fn save_export_preserves_recording() {
    let studio = Studio::new();
    let recording = studio.project.join("source.wav");
    studio.refused("audio/save-export", json!({"file":"edit.wav","path": recording}), "save_failed").await;
}

#[tokio::test]
async fn list_download_range_and_replace() {
    let studio = Studio::new();
    let destination = studio.output.join("saved.wav");
    for after in [false, true] {
        if after {
            let (status, reply) = studio.send("POST", "audio/save-export", json!({"file":"edit.wav","path":destination})).await;
            assert_eq!(status, StatusCode::OK, "{reply}");
            assert_eq!(reply, json!({"path":destination,"bytes":10}));
            assert_eq!(fs::read(&destination).unwrap(), b"RIFFedited");
        }
        let (status, reply) = studio.send("GET", "audio/exports", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reply["dir"], json!(studio.project.join("exports")));
        let files = reply["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["file"], "edit.wav");
        assert_eq!(files[0]["bytes"], 10);
        assert!(files[0]["mtime"].is_u64());
        for range in [false, true] {
            let mut request = Request::builder().uri("/projects/audio/exports/edit.wav").header(header::HOST, "127.0.0.1:8797");
            if range {
                request = request.header(header::RANGE, "bytes=4-7");
            }
            let response = studio.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), if range { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK });
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(&bytes[..], if range { &b"edit"[..] } else { &b"RIFFedited"[..] });
        }
    }
}

#[tokio::test]
async fn archive_save_as_and_nested_text() {
    let studio = Studio::new();
    let (status, package) = studio.send("POST", "book/package", json!({"audio":false})).await;
    assert_eq!(status, StatusCode::OK, "{package}");
    let archive = package["file"].as_str().unwrap();
    assert!(archive.ends_with(".speechproj"));
    let exports = studio.project.parent().unwrap().join("book/exports");
    let destination = studio.output.join("Моя книга.speechproj");
    let uri = format!("book/exports/{archive}/save-as");
    let expected = archive.to_owned();
    let pick = destination.clone();
    let (status, reply) = PICK.scope(Box::new(move |name| {
        assert_eq!(name, Some(expected.as_str()));
        Some(pick.clone())
    }), studio.send("POST", &uri, json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({"path":destination,"bytes":package["bytes"]}));
    assert_eq!(fs::read(&destination).unwrap(), fs::read(exports.join(archive)).unwrap());

    fs::create_dir(exports.join("parts")).unwrap();
    fs::write(exports.join("parts/page.txt"), b"page").unwrap();
    let (status, reply) = PICK.scope(choice(None, Some(studio.output.clone())),
        studio.send("POST", "book/exports-to-folder", json!({"files":["text.txt","parts/page.txt"]}))).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({"folder":studio.output,"copied":2}));
    assert_eq!(fs::read(studio.output.join("text.txt")).unwrap(), b"chapter");
    assert_eq!(fs::read(studio.output.join("page.txt")).unwrap(), b"page");
    let (status, reply) = studio.send("POST", "audio/save-export", json!({"file":"edit.wav","path":studio.output})).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({"path":studio.output.join("edit.wav"),"bytes":10}));
    assert_eq!(fs::read(studio.output.join("edit.wav")).unwrap(), b"RIFFedited");
}

#[tokio::test]
async fn missing_inputs_and_cancel() {
    let studio = Studio::new();
    let before = studio.contents();
    for (method, uri) in [("GET", "audio/exports/missing.wav"), ("POST", "audio/exports/missing.wav/save-as")] {
        let (status, reply) = studio.send(method, uri, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(reply["error"], "no_file");
        assert_eq!(reply["detail"], "missing.wav");
        assert_eq!(studio.contents(), before);
    }
    for body in [json!({"file":"edit.wav"}), json!({"path":studio.output})] {
        let reply = studio.refused("audio/save-export", body, "bad_request").await;
        assert_eq!(reply["detail"], "file and path are needed");
    }
    studio.refused("audio/save-export", json!({"file":"missing.wav","path":studio.output.join("saved.wav")}), "save_failed").await;
    let cancelled = PICK.scope(choice(Some("edit.wav"), None), studio.send("POST", "audio/exports/edit.wav/save-as", json!({}))).await;
    assert_eq!(cancelled, (StatusCode::OK, json!({"path":null})));
    assert_eq!(studio.contents(), before);
    let cancelled = PICK.scope(choice(None, None), studio.send("POST", "audio/exports-to-folder", json!({"files":["edit.wav"]}))).await;
    assert_eq!(cancelled, (StatusCode::OK, json!({"folder":null})));
    assert_eq!(studio.contents(), before);
}

#[tokio::test]
async fn protect_tracks_projects_and_import() {
    let studio = Studio::new();
    let workspace = studio.project.parent().unwrap();
    fs::create_dir(studio.project.join("work")).unwrap();
    for track in ["work/A.wav", "work/B.wav"] {
        fs::write(studio.project.join(track), track).unwrap();
    }
    let origin = studio.root.path().join("Запись оригинал.wav");
    for path in [
        studio.project.join("work/A.wav"), studio.project.join("work/B.wav"),
        studio.project.join("project.json"), studio.project.join(".project.rev"),
        studio.project.join("exports/edit.wav"), workspace.join("book/project.json"),
        workspace.join("book/exports/text.txt"), origin.clone(),
    ] {
        studio.refused("audio/save-export", json!({"file":"edit.wav","path":path}), "save_failed").await;
        PICK.scope(choice(Some("edit.wav"), Some(path)), studio.refused("audio/exports/edit.wav/save-as", json!({}), "save_failed")).await;
    }
    #[cfg(windows)]
    let origin = studio.root.path().join("ЗАПИСЬ ОРИГИНАЛ.WAV");
    studio.refused("book/save-export", json!({"file":"text.txt","path":origin}), "save_failed").await;
    studio.refused("book/save-export", json!({"file":"text.txt","path":studio.project.join("source.wav")}), "save_failed").await;
    studio.refused("audio/exports-to-folder", json!({"files":["edit.wav"],"folder":workspace.join("book/exports")}), "save_failed").await;
}

#[tokio::test]
async fn reject_hardlinks_on_both_sides() {
    let studio = Studio::new();
    let alias = studio.output.join("edit.wav");
    fs::hard_link(studio.project.join("source.wav"), &alias).unwrap();
    studio.refused("audio/save-export", json!({"file":"edit.wav","path":alias}), "save_failed").await;
    studio.refused("audio/exports-to-folder", json!({"files":["edit.wav"],"folder":studio.output}), "save_failed").await;
    fs::hard_link(studio.project.join("exports/edit.wav"), studio.output.join("alias.wav")).unwrap();
    studio.refused("audio/save-export", json!({"file":"edit.wav","path":studio.output.join("saved.wav")}), "save_failed").await;
}

#[tokio::test]
async fn preflight_entire_folder() {
    let studio = Studio::new();
    let exports = studio.project.join("exports");
    fs::create_dir(exports.join("other")).unwrap();
    fs::write(exports.join("other/edit.wav"), b"another").unwrap();
    fs::write(studio.output.join("edit.wav"), b"old").unwrap();
    for (second, error) in [
        (json!("other/edit.wav"), "save_failed"),
        (json!("../source.wav"), "bad_request"),
        (json!("../../book/exports/text.txt"), "bad_request"),
        (json!("missing.wav"), "save_failed"),
        (json!(17), "bad_request"),
    ] {
        studio.refused("audio/exports-to-folder", json!({"files":["edit.wav",second],"folder":studio.output}), error).await;
    }
}

#[tokio::test]
async fn failed_stream_and_retry() {
    let studio = Studio::new();
    fs::write(studio.project.join("exports/saved.wav"), b"complete").unwrap();
    let request = json!({"files":["edit.wav","saved.wav"],"folder":studio.output});
    let fault: Fault = Arc::new(|path, file| {
        if path.ends_with("saved.wav") {
            file.write_all(b"partial")?;
            return Err(io::Error::other("interrupted stream"));
        }
        Ok(())
    });
    let reply = FAULT.scope(fault, studio.refused("audio/exports-to-folder", request.clone(), "save_failed")).await;
    assert_eq!(reply["detail"], "interrupted stream");
    let (status, reply) = studio.send("POST", "audio/exports-to-folder", request).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({"folder":studio.output,"copied":2}));
    assert_eq!(fs::read(studio.output.join("saved.wav")).unwrap(), b"complete");
    assert_eq!(fs::read(studio.output.join("edit.wav")).unwrap(), b"RIFFedited");
    assert_eq!(fs::read_dir(&studio.output).unwrap().count(), 2);
}

#[tokio::test]
async fn changed_parent_or_destination() {
    let studio = Studio::new();
    let exports = studio.project.join("exports");
    fs::create_dir(exports.join("part")).unwrap();
    fs::write(exports.join("part/page.txt"), b"original").unwrap();
    let fault: Fault = Arc::new(move |_, _| {
        fs::rename(exports.join("part/page.txt"), exports.join("page.txt"))?;
        fs::rename(exports.join("part"), exports.join("moved"))?;
        fs::create_dir(exports.join("part"))?;
        fs::rename(exports.join("page.txt"), exports.join("part/page.txt"))
    });
    let (status, reply) = FAULT.scope(fault, studio.send("POST", "audio/exports-to-folder",
        json!({"files":["part/page.txt"],"folder":studio.output}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["error"], "save_failed");
    assert!(studio.project.join("exports/moved").is_dir());
    assert_eq!(fs::read(studio.project.join("exports/part/page.txt")).unwrap(), b"original");
    assert_eq!(fs::read_dir(&studio.output).unwrap().count(), 1);
    assert_eq!(fs::read(studio.output.join("saved.wav")).unwrap(), b"previous");

    let output = studio.output.clone();
    let fault: Fault = Arc::new(move |_, _| {
        fs::rename(output.join("saved.wav"), output.join("earlier.wav"))?;
        fs::write(output.join("saved.wav"), b"new owner")
    });
    let path = studio.output.join("saved.wav");
    let (status, reply) = FAULT.scope(fault, PICK.scope(choice(Some("edit.wav"), Some(path.clone())),
        studio.send("POST", "audio/exports/edit.wav/save-as", json!({})))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["error"], "save_failed");
    assert_eq!(fs::read(&path).unwrap(), b"new owner");
    assert_eq!(fs::read(studio.output.join("earlier.wav")).unwrap(), b"previous");
    assert_eq!(fs::read(studio.project.join("exports/edit.wav")).unwrap(), b"RIFFedited");
    assert_eq!(fs::read_dir(&studio.output).unwrap().count(), 2);

    #[cfg(windows)]
    {
        let redirect = studio.output.join("redirect");
        match std::os::windows::fs::symlink_dir(&studio.project, &redirect) {
            Ok(()) => {
                studio.refused("audio/save-export", json!({"file":"edit.wav","path":redirect.join("source.wav")}), "save_failed").await;
                studio.refused("audio/exports-to-folder", json!({"files":["edit.wav"],"folder":redirect}), "save_failed").await;
            }
            Err(error) if error.raw_os_error() == Some(1314) => eprintln!("symlink_dir: {error}"),
            Err(error) => panic!("symlink_dir: {error}"),
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_directories_and_leaves() {
    use std::os::unix::fs::symlink;
    let studio = Studio::new();
    symlink(&studio.project, studio.project.join("exports/part")).unwrap();
    symlink(&studio.project, studio.output.join("redirect")).unwrap();
    symlink(studio.project.join("source.wav"), studio.output.join("link.wav")).unwrap();
    studio.refused("audio/exports-to-folder", json!({"files":["part/source.wav"],"folder":studio.output}), "save_failed").await;
    for file in ["link.wav", "redirect/source.wav"] {
        studio.refused("audio/save-export", json!({"file":"edit.wav","path":studio.output.join(file)}), "save_failed").await;
    }
}
