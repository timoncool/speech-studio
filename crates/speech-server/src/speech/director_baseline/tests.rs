use super::*;
use crate::speech::{http::director, review_montage, save, SpeechProject};
use axum::{body::{to_bytes, Body}, extract::Request, routing::{get, post, put}, Router};
use tower::ServiceExt;

struct Book {
    root: tempfile::TempDir,
    p: SpeechPaths,
    pid: String,
    project: SpeechProject,
}

impl Book {
    fn new(count: usize) -> Self {
        let root = tempfile::tempdir().unwrap();
        let p = paths(&AppState::new(root.path()));
        let pid = project::new_id();
        let mut project = review_montage::fixture(&p, &pid, count.max(1));
        project.chapters[0].blocks.truncate(count);
        save(&p.workspace, &pid, &project).unwrap();
        Self { root, p, pid, project }
    }

    fn chapter(&self) -> &str {
        &self.project.chapters[0].id
    }

    fn save(&self) {
        save(&self.p.workspace, &self.pid, &self.project).unwrap();
    }

    fn revision(&self) -> u64 {
        project_revision_at(&self.p.workspace.join(&self.pid)).unwrap()
    }

    async fn request(&self, method: &str, suffix: &str, body: Value) -> (u16, Value) {
        let router = Router::new()
            .route("/projects/{pid}/director/baselines", get(director::baselines).post(director::create_baseline))
            .route("/projects/{pid}/director/baselines/{id}", put(director::replace_baseline))
            .route("/projects/{pid}/director/baselines/{id}/compare", post(director::compare_baseline))
            .with_state(AppState::new(self.root.path()));
        let request = Request::builder().method(method)
            .uri(format!("/projects/{}/director/baselines{suffix}", self.pid))
            .header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
        let response = router.oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn list(&self) -> Value {
        let (status, list) = self.request("GET", &format!("?chapter={}", self.chapter()), Value::Null).await;
        assert_eq!(status, 200, "{list}");
        list
    }

    async fn create(&self) -> String {
        let list = self.list().await;
        let body = json!({"chapter":self.chapter(),"name":"Дубль","revision":list["revision"],"snapshot":list["snapshot"]});
        let (status, reply) = self.request("POST", "", body).await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(reply["revision"], self.revision());
        reply["baseline"]["id"].as_str().unwrap().to_owned()
    }

    async fn compare(&self, id: &str) -> Value {
        let input = Inputs::read(&self.p, &self.pid).unwrap();
        let body = json!({"chapter":self.chapter(),"snapshot":input.snapshot});
        let (status, reply) = self.request("POST", &format!("/{id}/compare"), body).await;
        assert_eq!(status, 200, "{reply}");
        reply
    }
}

#[tokio::test]
async fn empty_and_large_chapters_round_trip() {
    let mut book = Book::new(0);
    let empty = book.create().await;
    assert_eq!(book.compare(&empty).await["blocks"], json!([]));
    book.project.chapters[0].blocks = (0..4096).map(|i| project::Block {
        id:format!("b{i}"), text:"Example.".into(), speaker:"Reader".into(), ..Default::default()
    }).collect();
    book.save();
    let large = book.create().await;
    assert_ne!(empty, large);
    assert_eq!(book.list().await["baselines"].as_array().unwrap().len(), 2);
    let result = book.compare(&large).await;
    let blocks = result["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 4096);
    assert!(blocks.iter().all(|b| b["kind"] == "unchanged"));
    assert_eq!(result["moves"], json!([]));
    assert_eq!(book.compare(&empty).await["blocks"][0]["kind"], "added");
}

#[tokio::test]
async fn insertion_deletion_and_relative_moves() {
    let mut book = Book::new(5);
    let id = book.create().await;
    let original = book.compare(&id).await;
    assert_eq!(original, book.compare(&id).await);
    assert_eq!(original["blocks"][0]["before"]["wpm"], 120.0);
    let blocks = &mut book.project.chapters[0].blocks;
    let first = blocks.pop().unwrap();
    let deleted = first.id.clone();
    book.save();
    let removal = book.compare(&id).await;
    assert_eq!(removal["blocks"][4]["id"], deleted);
    assert_eq!(removal["blocks"][4]["kind"], "removed");
    assert_eq!(removal["moves"], json!([]));
    let short = book.create().await;
    book.project.chapters[0].blocks.insert(0, first);
    book.save();
    let insertion = book.compare(&short).await;
    assert_eq!(insertion["moves"], json!([]));
    assert_eq!(insertion["blocks"][0]["kind"], "added");
    assert!(insertion["blocks"].as_array().unwrap()[1..].iter().all(|b| b["kind"] == "unchanged"));
    let moved = book.compare(&id).await;
    assert_eq!(moved["moves"], json!([
        {"before":[4,5],"after":[0,1]}, {"before":[0,4],"after":[1,5]}
    ]));
}

#[tokio::test]
async fn same_size_bytes_take_and_missing_timing() {
    let mut book = Book::new(2);
    book.project.chapters[0].blocks[1].takes[0].qc = None;
    book.save();
    let id = book.create().await;
    let dir = jobs::takes_dir(&book.p, &book.pid);
    let file = dir.join("0.wav");
    let audio = fs::read(&file).unwrap();
    fs::write(dir.join("other.wav"), &audio).unwrap();
    let block = &mut book.project.chapters[0].blocks[0];
    let mut next = block.takes[0].clone();
    next.n = 2;
    next.file = "other.wav".into();
    block.takes.push(next);
    block.active = Some(2);
    block.approved_take = Some(2);
    book.save();
    let result = book.compare(&id).await;
    assert_eq!(result["blocks"][0]["kind"], "changed");
    assert_eq!(result["blocks"][0]["before"]["take"], 1);
    assert_eq!(result["blocks"][0]["after"]["take"], 2);
    for side in ["before","after"] {
        assert_eq!(result["blocks"][1][side]["reason"], "no_timings");
        assert!(result["blocks"][1][side]["wpm"].is_null());
    }
    let mut changed = audio;
    *changed.last_mut().unwrap() ^= 1;
    fs::write(&file, changed).unwrap();
    assert_eq!(book.compare(&id).await["blocks"][0]["before"]["source"], "changed");
    fs::remove_file(file).unwrap();
    let result = book.compare(&id).await;
    assert_eq!(result["blocks"][0]["before"]["source"], "missing");
    assert_eq!(result["blocks"][0]["after"]["source"], "available");
}

#[tokio::test]
async fn provisional_recording_is_not_a_baseline_source() {
    let mut book = Book::new(1);
    let block = &mut book.project.chapters[0].blocks[0];
    block.review.clear();
    block.approved_take = None;
    block.takes[0].source = "own".into();
    block.takes[0].pending_recording = Some("unverified".into());
    book.save();
    let id = book.create().await;
    let result = book.compare(&id).await;
    let side = &result["blocks"][0]["before"];
    assert_eq!(side["reason"], "pending");
    assert!(side["take"].is_null() && side["wpm"].is_null());
    let stored = catalog(&book.p, &book.pid, book.chapter()).unwrap();
    let frozen = &stored[0].blocks[0];
    assert!(frozen.file.is_none() && frozen.hash.is_none());
}

#[tokio::test]
async fn same_slot_overwrite_invalidates_the_review_and_old_audio() {
    let book = Book::new(1);
    let id = book.create().await;
    let list = book.list().await;
    let revision = book.revision();
    let file = jobs::takes_dir(&book.p, &book.pid).join("0.wav");
    let mut audio = fs::read(&file).unwrap();
    *audio.last_mut().unwrap() ^= 1;
    fs::write(&file, audio).unwrap();
    let body = json!({"chapter":book.chapter(),"name":"New","revision":revision,
        "snapshot":list["snapshot"],"baseline_revision":revision});
    assert_eq!(book.request("PUT", &format!("/{id}"), body).await.0, 409);
    assert_eq!(book.revision(), revision);
    let result = book.compare(&id).await;
    assert_eq!(result["blocks"][0]["kind"], "changed");
    assert_eq!(result["blocks"][0]["before"]["source"], "changed");
    fs::remove_file(file).unwrap();
    let result = book.compare(&id).await;
    assert_eq!(result["blocks"][0]["before"]["source"], "missing");
    assert_eq!(result["blocks"][0]["after"]["source"], "missing");
    assert!(result["blocks"][0]["after"]["seconds"].is_null());
}

#[tokio::test]
async fn exact_replace_and_rejections() {
    let mut book = Book::new(1);
    let id = book.create().await;
    let path = format!("/{id}");
    let revision = book.revision();
    let list = book.list().await;
    let body = json!({"chapter":book.chapter(),"name":"New","revision":revision,
        "snapshot":list["snapshot"],"baseline_revision":revision});
    let file = catalog_path(&book.p, &book.pid, book.chapter());
    let bytes = fs::read(&file).unwrap();
    for (field, value, status) in [
        ("name",json!("../bad"),400), ("name",json!(" "),400),
        ("snapshot",json!("stale"),409), ("baseline_revision",json!(0),409),
        ("revision",json!(0),409)
    ] {
        let mut bad = body.clone();
        bad[field] = value;
        assert_eq!(book.request("PUT", &path, bad).await.0, status);
    }
    assert_eq!(book.request("PUT", "/bad", body.clone()).await.0, 400);
    let original = std::mem::replace(&mut book.pid, project::new_id());
    book.save();
    let other = book.list().await;
    assert_eq!(other["baselines"], json!([]));
    let compare = json!({"chapter":book.chapter(),"snapshot":other["snapshot"]});
    assert_eq!(book.request("POST", &format!("{path}/compare"), compare).await.0, 404);
    book.pid = original;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _deny_delete = fs::File::options().read(true).share_mode(1).open(&file).unwrap();
        assert_eq!(book.request("PUT", &path, body.clone()).await.0, 500);
    }
    assert_eq!(book.revision(), revision);
    assert_eq!(fs::read(file).unwrap(), bytes);
    let (a,b) = tokio::join!(book.request("PUT", &path, body.clone()), book.request("PUT", &path, body));
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(statuses, [200,409]);
    assert_eq!(book.revision(), revision + 1);
    assert_eq!(book.list().await["baselines"][0]["name"], "New");
}
