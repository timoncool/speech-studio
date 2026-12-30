use super::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use axum::Router;
use crate::text::pron_dict::Entry;
use std::collections::HashSet;
use std::fs;
use tower::ServiceExt;

fn saved_project(root: &Path) -> (Router, String) {
    let pid = sp::new_id();
    let workspace = root.join("workspace");
    let takes = workspace.join(&pid).join("takes");
    fs::create_dir_all(&takes).unwrap();
    fs::write(takes.join("saved.wav"), b"RIFF-saved").unwrap();
    let mut project = sp::from_lines("Книга", "Анна: Привет!\nБорис: Привет!", "Автор");
    project.key = "original-key".into();
    project.settings.lang = "ru".into();
    project.settings.voice = Some("Чтец".into());
    project.cast.insert("Анна".into(), "Алиса".into());
    project.characters.insert("Анна".into(), sp::Character { gender: "female".into(), age: "adult".into() });
    project.book = Some(sp::BookMeta { title: "Оригинал".into(), author: "Писатель".into(), cover: None });
    project.dictionary.push(Entry { id: "e1".into(), find: "замок".into(), say: "з+амок".into(), ..Default::default() });
    let first = &mut project.chapters[0].blocks[0];
    first.takes.push(sp::Take { n: 1, file: "saved.wav".into(), duration: 1.5, ..Default::default() });
    first.active = Some(1);
    crate::speech::save(&workspace, &pid, &project).unwrap();
    (crate::build_router(crate::AppState::new(root)), pid)
}

fn request(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder().method(method).uri(uri).header(header::HOST, "127.0.0.1:8797")
}

#[tokio::test]
async fn sampling_rejected_before_creation_or_key_replay() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let app = crate::build_router(state.clone());
    let post = |body: Value| request("POST", "/projects")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string())).unwrap();
    let defaults = json!({"text":"Hello","key":"saved","engine":"higgs","seed":null,
        "temperature":null,"top_k":null,"top_p":null,"max_tokens":null,"steps":null});
    let (status, _, made) = send(&app, post(defaults)).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let params = &made["project"]["settings"]["params"];
    assert_eq!(params["temperature"], 0.8);
    assert_eq!(params["seed_mode"], "random");
    let pid = made["project_id"].as_str().unwrap();
    let before = get(&app, pid).await;
    let entries = || fs::read_dir(&state.workspace).unwrap()
        .map(|entry| entry.unwrap().file_name()).collect::<HashSet<_>>();
    let original = entries();
    for (field, min, max, integer) in [
        ("seed", 0.0, 2147483647u64, true),
        ("temperature", 0.05, 2, false),
        ("top_k", 1.0, 500, true),
        ("top_p", 0.05, 1, false),
        ("max_tokens", 0.0, 4096, true),
        ("steps", 1.0, 32, true),
    ] {
        let mut invalid = vec![json!(-1), json!(max + 1), json!(u64::MAX), json!(1e30), json!(true), json!("1")];
        if integer {
            invalid.push(json!(1.5));
        }
        if min > 0.0 {
            invalid.push(json!(0));
        }
        for value in invalid {
            for key in ["new", "saved"] {
                let body = json!({"text":"Hello","key":key,(field):value});
                let (status, _, error) = send(&app, post(body)).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {value}");
                assert_eq!(error["error"], "bad_project");
                let detail = error["detail"].as_str().unwrap();
                assert!(detail.contains(field) && detail.contains(&format!("{min}..={max}")), "{detail}");
            }
        }
    }
    assert_eq!(entries(), original);
    assert_eq!(get(&app, pid).await, before);
    assert!(state.jobs.list(None).await.is_empty());
}

fn replacement(pid: &str, body: &Value) -> Request<Body> {
    request("POST", &format!("/projects/{pid}/text"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Option<u64>, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let revision = response.headers().get("x-project-rev").map(|v| v.to_str().unwrap().parse().unwrap());
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, revision, serde_json::from_slice(&bytes).unwrap())
}

async fn get(app: &Router, pid: &str) -> (u64, Value) {
    let req = request("GET", &format!("/projects/{pid}")).body(Body::empty()).unwrap();
    let (status, revision, project) = send(app, req).await;
    assert_eq!(status, StatusCode::OK, "{project}");
    (revision.unwrap(), project)
}

async fn replace(root: &Path, app: &Router, pid: &str, body: Value, expected_name: &str) -> SpeechProject {
    let workspace = root.join("workspace");
    let mut expected = crate::speech::load(&workspace, pid).unwrap();
    let (before, _) = get(app, pid).await;
    let (status, revision, posted) = send(app, replacement(pid, &body)).await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(revision, Some(before + 1));
    assert!(posted.get("_studio_rev").is_none());
    assert_eq!(posted["dictionary"], json!([]));
    assert!(posted["chapters"].is_array());
    let (after, reopened) = get(app, pid).await;
    assert_eq!(Some(after), revision);
    assert_eq!(reopened["chapters"], posted["chapters"]);
    assert_eq!(reopened["status"], posted["status"]);
    let project: SpeechProject = serde_json::from_value(posted).unwrap();
    assert_eq!(serde_json::from_value::<SpeechProject>(reopened).unwrap(), project);
    expected.name = expected_name.into();
    expected.chapters = project.chapters.clone();
    assert_eq!(crate::speech::load(&workspace, pid).unwrap(), expected);
    expected.dictionary.clear();
    assert_eq!(project, expected);
    let mut ids = HashSet::new();
    for chapter in &project.chapters {
        assert!(!chapter.id.is_empty() && ids.insert(&chapter.id));
        for block in &chapter.blocks {
            assert!(!block.id.is_empty() && ids.insert(&block.id));
        }
    }
    project
}

fn assert_chapter(chapter: &sp::Chapter, title: &str, turns: &[(&str, &str)]) {
    assert_eq!(chapter.title, title);
    let actual: Vec<_> = chapter.blocks.iter().map(|b| (b.speaker.as_str(), b.text.as_str())).collect();
    assert_eq!(actual, turns);
}

#[tokio::test]
async fn files_share_dialogue_evidence_and_keep_their_stems_and_order() {
    let root = tempfile::tempdir().unwrap();
    let (app, pid) = saved_project(root.path());
    let body = json!({
        "text": "", "name": "  Новая книга  ",
        "files": [
            {"name": "one.part.txt", "text": "Анна: Раз."},
            {"name": "skip.txt", "text": " \r\n\t"},
            {"name": "two.md", "text": "Борис: Два."}
        ]
    });
    let project = replace(root.path(), &app, &pid, body, "Новая книга").await;
    assert_eq!(project.chapters.len(), 2);
    assert_chapter(&project.chapters[0], "one.part", &[("Анна", "Раз.")]);
    assert_chapter(&project.chapters[1], "two", &[("Борис", "Два.")]);
}

#[tokio::test]
async fn blank_split_keeps_long_file_paragraphs_with_the_studio_narrator() {
    let _language = crate::i18n::test_language("ru");
    let root = tempfile::tempdir().unwrap();
    let (app, pid) = saved_project(root.path());
    let paragraph = "Начался новый день. ".repeat(30);
    let body = json!({
        "text": "", "name": "", "split": "blank",
        "files": [{"name": "prose.txt", "text": format!("{paragraph}\n\nКонец.")}]
    });
    let project = replace(root.path(), &app, &pid, body, "Книга").await;
    let narrator = t!("speech-narrator");
    assert_eq!(project.chapters.len(), 1);
    assert_chapter(&project.chapters[0], "prose", &[(&narrator, paragraph.trim()), (&narrator, "Конец.")]);
}

#[tokio::test]
async fn file_lines_keep_more_than_eight_roles_and_the_requested_narrator() {
    let root = tempfile::tempdir().unwrap();
    let (app, pid) = saved_project(root.path());
    let names = ["Анна", "Борис", "Вера", "Глеб", "Даша", "Егор", "Жан", "Зоя", "Игорь", "Анна"];
    let lines = names.map(|name| format!("{name}: Да.")).join("\n");
    let body = json!({
        "text": "", "split": "lines", "narrator": "  Автор  ",
        "files": [{"name": "сцена.txt", "text": format!("{lines}\nТишина.")}]
    });
    let project = replace(root.path(), &app, &pid, body, "Книга").await;
    let mut turns = names.map(|name| (name, "Да.")).to_vec();
    turns.push(("Автор", "Тишина."));
    assert_eq!(project.chapters.len(), 1);
    assert_chapter(&project.chapters[0], "сцена", &turns);
}

#[tokio::test]
async fn markers_do_not_voice_titles_or_erase_the_name() {
    let root = tempfile::tempdir().unwrap();
    let (app, pid) = saved_project(root.path());
    let body = json!({
        "text": "# Первая\nАнна: Да.\n---\nБорис: Нет.\n# Пустая",
        "split": "markers", "name": " \t "
    });
    let project = replace(root.path(), &app, &pid, body, "Книга").await;
    assert_eq!(project.chapters.len(), 2);
    assert_chapter(&project.chapters[0], "Первая", &[("Анна", "Да.")]);
    assert_chapter(&project.chapters[1], "", &[("Борис", "Нет.")]);
}

#[tokio::test]
async fn explicit_clear_preserves_metadata_dictionary_and_downloadable_take() {
    let root = tempfile::tempdir().unwrap();
    let (app, pid) = saved_project(root.path());
    let project = replace(root.path(), &app, &pid, json!({"text": ""}), "Книга").await;
    assert!(project.chapters.is_empty());
    let req = request("GET", &format!("/projects/{pid}/takes/saved.wav")).body(Body::empty()).unwrap();
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(&to_bytes(response.into_body(), usize::MAX).await.unwrap()[..], b"RIFF-saved");
}

#[tokio::test]
async fn refused_replacements_leave_project_bytes_revision_and_content_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let (app, pid) = saved_project(root.path());
    let file = root.path().join("workspace").join(&pid).join("project.json");
    let original = fs::read(&file).unwrap();
    let before = get(&app, &pid).await;
    let valid = json!({"name": "one.txt", "text": "Раз."});
    for mut body in [
        json!({"files": [valid]}),
        json!({"text": 42}),
        json!({"text": "", "files": [valid, {"name": "two.txt", "text": 2}]}),
        json!({"text": "", "files": [{"name": false, "text": "Два."}]}),
        json!({"text": "", "files": valid}),
        json!({"text": "", "files": null}),
        json!({"text": "", "files": []}),
        json!({"text": "", "files": [{"name": "skip", "text": " \n"}, {"name": "empty", "text": ""}]}),
        json!({"text": "", "files": [{"name": "pause", "text": "* * *"}]}),
        json!({"text": "Раз.", "files": [valid]}),
        json!({"text": " ", "files": [valid]}),
        json!({"text": "", "files": [valid], "split": "markers"}),
        json!({"text": "", "files": [valid], "split": "unknown"}),
        json!({"text": "# Начало\n---\n# Конец", "split": "markers"}),
        json!({"text": "# Начало\n* * *", "split": "markers"}),
        json!({"text": "Раз.", "split": "unknown"}),
        json!({"text": "", "split": 1}),
    ] {
        body["name"] = json!("Не сохранять");
        let (status, _, error) = send(&app, replacement(&pid, &body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {error}");
        assert_eq!(error["error"], "bad_project");
        assert_eq!(fs::read(&file).unwrap(), original, "{body}");
        assert_eq!(get(&app, &pid).await, before, "{body}");
    }
}

#[tokio::test]
async fn multipart_srt_preserves_repeated_words_speakers_and_overlapping_cues() {
    let root = tempfile::tempdir().unwrap();
    let app = crate::build_router(crate::AppState::new(root.path()));
    let multipart = concat!(
        "--speech\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nДиалог\r\n",
        "--speech\r\nContent-Disposition: form-data; name=\"file\"; filename=\"scene.srt\"\r\n",
        "Content-Type: application/x-subrip\r\n\r\n",
        "1\r\n00:00:00,000 --> 00:00:02,125\r\nАнна: Да.\r\n\r\n",
        "2\r\n00:00:00,000 --> 00:00:01,250\r\n[Борис] Да.\r\n\r\n",
        "3\r\n00:00:01,000 --> 00:00:03,750\r\nАнна: Да.\r\n\r\n",
        "4\r\n00:00:04,000 --> 00:00:06,500\r\n<v Вера>Глеб: Нет.</v>\r\n--speech--\r\n"
    );
    let req = request("POST", "/projects/from-subtitles")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=speech")
        .body(Body::from(multipart))
        .unwrap();
    let (status, _, result) = send(&app, req).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let pid = result["project_id"].as_str().unwrap();
    assert!(sp::is_pid(pid));
    let (_, reopened) = get(&app, pid).await;
    assert_eq!(reopened["chapters"], result["project"]["chapters"]);
    assert_eq!(reopened["name"], "Диалог");
    assert_eq!(reopened["settings"]["timeline"], true);
    let project: SpeechProject = serde_json::from_value(result["project"].clone()).unwrap();
    assert_eq!(project.name, "Диалог");
    assert!(project.settings.timeline);
    assert_eq!(project.chapters.len(), 1);
    let expected = [
        ("Анна", "Да.", 0.0, 2.125),
        ("Борис", "Да.", 0.0, 1.25),
        ("Анна", "Да.", 1.0, 3.75),
        ("Вера", "Глеб: Нет.", 4.0, 6.5),
    ];
    assert_eq!(project.blocks().count(), expected.len());
    let mut ids = HashSet::new();
    for (block, (speaker, text, start, end)) in project.blocks().zip(expected) {
        assert!(!block.id.is_empty() && ids.insert(&block.id));
        assert_eq!((block.speaker.as_str(), block.text.as_str()), (speaker, text));
        assert_eq!((block.start, block.end), (Some(start), Some(end)));
    }
}
