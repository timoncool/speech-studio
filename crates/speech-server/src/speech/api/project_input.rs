use super::{
    joined, json, paths, refuse, shown, sp,
    AppState, AxPath, IntoResponse, Json, Path, Response, SpeechProject, State, StatusCode, Value,
};
use crate::speech::corpus;

/// Проект Speech с ключом инструмента агента.
fn keyed_project(workspace: &Path, key: &str) -> Option<(String, SpeechProject)> {
    std::fs::read_dir(workspace).ok()?.flatten().find_map(|e| {
        let pid = e.file_name().to_string_lossy().into_owned();
        let project = crate::speech::load(workspace, &pid).ok()?;
        (project.key == key).then_some((pid, project))
    })
}

/// The engine settings a request may give a new project, each over the engine's default; an engine reads those it has.
struct SamplingArgs {
    temperature: Option<f64>,
    top_k: Option<u32>,
    top_p: Option<f64>,
    max_tokens: Option<u32>,
    steps: Option<u32>,
}

impl SamplingArgs {
    fn of(body: &Value) -> Self {
        let float = |n: &str| body.get(n).and_then(Value::as_f64);
        let int = |n: &str| body.get(n).and_then(Value::as_u64).map(|v| v.min(u32::MAX as u64) as u32);
        SamplingArgs { temperature: float("temperature"), top_k: int("top_k"), top_p: float("top_p"), max_tokens: int("max_tokens"), steps: int("steps") }
    }
}

/// POST /projects {name, text?, voice?, lang?, seed?, temperature?, top_k?, top_p?, max_tokens?, loudness?} — новый проект
/// Speech: текст режется на блоки (абзацы или диалог); `seed` фиксирует сид дублей, остальное — настройки проекта.
pub async fn create(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let name = body.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| t!("speech-untitled"));
    let text = body.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    let voice = body.get("voice").and_then(Value::as_str).map(str::to_string).filter(|v| !v.is_empty());
    let lang = body.get("lang").and_then(Value::as_str).map(str::to_string);
    let block_chars = match sp::parse_block_chars(body.get("block_chars")) {
        Ok(value) => value,
        Err(detail) => return refuse(StatusCode::BAD_REQUEST, "speech-block-chars-invalid", detail),
    };
    let p = paths(&st);
    let split = body.get("split").and_then(Value::as_str).unwrap_or("paragraphs").to_string();
    let key = body.get("key").and_then(Value::as_str).unwrap_or("").to_string();
    let engine = body.get("engine").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_string);
    let direction = body.get("direction").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
    let seed = body.get("seed").and_then(Value::as_u64);
    let sampling = SamplingArgs::of(&body);
    let loudness = body.get("loudness").and_then(Value::as_str).filter(|l| !l.is_empty()).map(str::to_string);
    let corpus_id = match body.get("corpus") {
        None => None,
        Some(Value::String(id)) if corpus::ids().contains(&id.as_str()) => Some(id.clone()),
        Some(value) => {
            let id = value.as_str().map_or_else(|| value.to_string(), str::to_string);
            return refuse(StatusCode::BAD_REQUEST, "bad_project", t!("speech-corpus-unknown", corpus = id));
        }
    };
    let mode = match crate::speech::drama_ipa::creation(corpus_id.as_deref(), &body) {
        Ok(mode) => mode,
        Err(error) => return refuse(StatusCode::BAD_REQUEST, "bad_project", error),
    };
    let named = body.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty());
    if !key.is_empty() {
        if let Some((pid, project)) = keyed_project(&p.workspace, &key) {
            if project.settings.drama_ipa_mode != mode {
                return refuse(StatusCode::CONFLICT, "request_conflict", "drama_ipa_mode");
            }
            return Json(json!({ "project_id": pid, "project": shown(&p, &project), "existing": true })).into_response();
        }
    }
    let files: Vec<(String, String)> = body
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|f| Some((f.get("name")?.as_str()?.to_string(), f.get("text")?.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<(String, Value, Option<sp::BlockCharsSummary>), String> {
        let narrator = t!("speech-narrator");
        let applied_limit = block_chars.filter(|_| corpus_id.is_none() && split == "paragraphs");
        let limit = applied_limit.unwrap_or(sp::BLOCK_CHARS);
        let mut project = if let Some(id) = corpus_id.as_deref() {
            let name = if named { name } else { t!("speech-corpus-name") };
            if id == "ru_hard" {
                corpus::project(&name, &narrator)
            } else {
                corpus::optional_project(id, &name, &narrator)
                    .ok_or_else(|| t!("speech-corpus-unknown", corpus = id.to_string()))?
            }
        } else if !files.is_empty() {
            sp::from_files_split_with_limit(&name, &files, &narrator, &split, limit)
        } else if split == "markers" {
            sp::from_marked_text(&name, &text, &narrator)
        } else if split == "lines" {
            sp::from_lines(&name, &text, &narrator)
        } else if split == "blank" {
            sp::from_blank_lines(&name, &text, &narrator)
        } else {
            sp::from_text_with_limit(&name, &text, &narrator, limit)
        };
        sp::ensure_first_block(&mut project, &narrator);
        project.settings.drama_ipa_mode = mode;
        project.settings.voice = voice;
        if let Some(l) = lang {
            project.settings.lang = l;
        }
        if let Some(e) = engine {
            // the setup component's id names the same engine
            let e = if e == crate::engines::supertonic::DIR { crate::engines::supertonic::ENGINE.to_string() } else { e };
            let Some(manifest) = crate::engines::get(&e) else {
                return Err(t!("speech-engine-unknown", engine = e));
            };
            project.settings.params.engine_defaults(&manifest);
            project.settings.engine = e;
        }
        if let Some(seed) = seed {
            project.settings.params.seed_mode = "fixed".into();
            project.settings.params.seed = seed % crate::engines::tts_host::SEED_RANGE;
        }
        let params = &mut project.settings.params;
        if let Some(v) = sampling.temperature {
            params.temperature = v;
        }
        if let Some(v) = sampling.top_k {
            params.top_k = v;
        }
        if let Some(v) = sampling.top_p {
            params.top_p = v;
        }
        if let Some(v) = sampling.max_tokens {
            params.max_tokens = v;
        }
        if let Some(v) = sampling.steps {
            params.steps = v;
        }
        if let Some(l) = loudness {
            project.settings.loudness = l;
        }
        // an engine that speaks only a library voice gets one, as the window offers it, so voicing does not fail for it
        if matches!(corpus_id.as_deref(), None | Some("ru_hard")) && project.settings.voice.is_none() {
            if let Some(m) = crate::engines::get(&project.settings.engine).filter(|m| m.needs_voice && m.presets.is_empty()) {
                // under «auto» the voice is of the language the project's text is read in, not the library's first by name
                let text: String = project.blocks().map(|b| b.text.as_str()).take(20).collect::<Vec<_>>().join(" ");
                let lang = crate::text::prep::block_lang(&text, &project.settings.lang);
                project.settings.voice = crate::voices::default_voice(&p.voices_dir, &lang, m.ref_text_required);
            }
        }
        crate::speech::validate(&project)?;
        project.key = key;
        if !direction.is_empty() {
            for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
                b.direction = direction.clone();
            }
        }
        let summary = applied_limit.map(|limit| sp::block_chars_summary(project.blocks(), limit));
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &project)?;
        Ok((pid, shown(&p, &project), summary))
    }))
    .await);
    match res {
        Ok(Ok((pid, project, summary))) => {
            let mut answer = json!({ "project_id": pid, "project": project });
            if let Some(summary) = summary {
                answer["block_chars"] = json!(summary);
            }
            Json(answer).into_response()
        }
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_project", e),
        Err(r) => r,
    }
}

/// POST /projects/{pid}/text {text, files?, split?, narrator?, name?} — заменить главы и при желании имя.
/// Пустой текст без файлов очищает главы; дубли убранных блоков остаются на диске.
pub async fn replace_text(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("bad project id {pid}"));
    }
    let p = paths(&st);
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let text = body.get("text").and_then(Value::as_str).ok_or_else(|| t!("speech-text-required"))?;
        let split = match body.get("split") {
            None => "paragraphs",
            Some(Value::String(mode)) => mode.as_str(),
            Some(other) => return Err(t!("speech-split-unknown", split = other.to_string())),
        };
        if !matches!(split, "paragraphs" | "blank" | "lines" | "markers") {
            return Err(t!("speech-split-unknown", split = split.to_string()));
        }
        let optional_name = |field: &str| match body.get(field) {
            None => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.trim()).filter(|s| !s.is_empty())),
            Some(_) => Err(format!("{field} must be a string")),
        };
        let name = optional_name("name")?;
        let narrator = optional_name("narrator")?.map(str::to_string).unwrap_or_else(|| t!("speech-narrator"));
        let files = body.get("files");
        let chapters = if let Some(files) = files {
            if !text.is_empty() || split == "markers" {
                return Err("files require empty text and split paragraphs, blank or lines".into());
            }
            let files = files.as_array().filter(|a| !a.is_empty()).ok_or("files must be a non-empty array")?;
            let mut scripts = Vec::with_capacity(files.len());
            for (index, file) in files.iter().enumerate() {
                let (Some(title), Some(content)) = (file.get("name").and_then(Value::as_str), file.get("text").and_then(Value::as_str)) else {
                    return Err(format!("files[{index}] must have string fields name and text"));
                };
                scripts.push((title.to_string(), content.to_string()));
            }
            sp::from_files_split(name.unwrap_or(""), &scripts, &narrator, split).chapters
        } else {
            sp::chapters_from_text(text, split, &narrator)
        };
        let needs_blocks = files.is_some() || (split == "markers" && !text.is_empty());
        if needs_blocks && chapters.iter().all(|c| c.blocks.is_empty()) {
            return Err("no text blocks in files or marked text".into());
        }

        // Проверяем историю и заменяем главы под одной блокировкой актуальной книги.
        crate::speech::storage::edit_snapshot(&p.workspace, &pid, |project| {
            if project.blocks().any(|block| sp::approved_number(block).is_some()) {
                return Err("cannot replace approved recordings".into());
            }
            let existing: std::collections::HashSet<_> = project.blocks().map(|b| &b.id).collect();
            if chapters.iter().flat_map(|c| &c.blocks).any(|b| existing.contains(&b.id)) {
                return Err("replacement requires new block IDs".into());
            }
            let mut replacement = project.clone();
            if let Some(name) = name {
                replacement.name = name.to_string();
            }
            replacement.replace_text_chapters(chapters);
            crate::speech::acting::check_transition(project, &replacement, false, &Default::default())?;
            *project = replacement;
            Ok(())
        }).map(|(_, project)| shown(&p, &project))
    }))
    .await);
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) if e.starts_with(crate::app::PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, crate::app::PROJECT_CHANGED, e),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_project", e),
        Err(r) => r,
    }
}

#[cfg(test)]
#[path = "project_input_tests.rs"]
mod project_input_tests;

#[cfg(test)]
mod block_chars_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request};
    use axum::Router;
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use tower::ServiceExt;

    fn post(path: &str, body: impl Into<Body>) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(path)
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.into())
            .unwrap()
    }

    async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    fn project_ids(root: &std::path::Path) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        let workspace = root.join("workspace");
        let Ok(entries) = std::fs::read_dir(workspace) else { return ids };
        for entry in entries.flatten() {
            if entry.path().join("project.json").is_file() {
                ids.insert(entry.file_name().to_string_lossy().into_owned());
            }
        }
        ids
    }

    fn block_texts(project: &Value) -> Vec<String> {
        serde_json::from_value::<SpeechProject>(project.clone()).unwrap().blocks().map(|block| block.text.clone()).collect()
    }

    fn summary_for(project: &Value, limit: usize) -> Value {
        let texts = block_texts(project);
        let mut summary = sp::BlockCharsSummary::new(limit);
        for text in &texts {
            summary.include(text);
        }
        json!(summary)
    }

    fn tree(root: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        let Ok(entries) = std::fs::read_dir(root) else { return out };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(tree(&path));
                out.insert(path, Vec::new());
            } else {
                out.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
        out
    }

    #[tokio::test]
    async fn invalid_block_chars_is_rejected_before_any_project_is_written() {
        let root = tempfile::tempdir().unwrap();
        let app = crate::build_router(AppState::new(root.path()));
        let before = tree(root.path());
        for bad in [json!(0), json!(-1), json!(1.5), json!("100"), json!(true)] {
            let (status, error) = send(&app, post("/projects", json!({"name": "Bad", "text": "Текст.", "block_chars": bad}).to_string())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(error["error"], "speech-block-chars-invalid");
            assert!(error["detail"].as_str().is_some_and(|detail| detail.contains("block_chars")));
            assert_eq!(tree(root.path()), before);
        }
        let overflow = r#"{"name":"Bad","text":"Текст.","block_chars":18446744073709551616}"#;
        let (status, error) = send(&app, post("/projects", overflow)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"], "speech-block-chars-invalid");
        assert!(project_ids(root.path()).is_empty());
    }

    #[tokio::test]
    async fn files_and_text_share_the_limit_and_unset_keeps_the_old_shape() {
        let root = tempfile::tempdir().unwrap();
        let app = crate::build_router(AppState::new(root.path()));
        let long = "Первое короткое предложение здесь. ".repeat(24);
        let files = json!([
            {"name": "one.txt", "text": long},
            {"name": "two.txt", "text": long}
        ]);
        let (status, files_100) = send(&app, post("/projects", json!({
            "name": "Files", "text": "", "files": files, "split": "paragraphs", "block_chars": 100
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{files_100}");
        let files_project = &files_100["project"];
        assert_eq!(files_project["chapters"].as_array().unwrap().len(), 2);
        assert_eq!(files_project["chapters"][0]["title"], "one");
        assert_eq!(files_project["chapters"][1]["title"], "two");
        assert!(block_texts(files_project).iter().all(|text| text.chars().count() <= 100));
        assert!(block_texts(files_project).len() > 4);
        assert_eq!(files_100["block_chars"], summary_for(files_project, 100));

        let (status, text_100) = send(&app, post("/projects", json!({
            "name": "Text100", "text": long, "split": "paragraphs", "block_chars": 100
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{text_100}");
        let one_text = block_texts(&text_100["project"]);
        let two_files = block_texts(files_project);
        assert_eq!(two_files.len(), one_text.len() * 2);
        assert_eq!(&two_files[..one_text.len()], one_text.as_slice());
        assert_eq!(&two_files[one_text.len()..], one_text.as_slice());
        assert_eq!(text_100["block_chars"], summary_for(&text_100["project"], 100));

        let (status, text_300) = send(&app, post("/projects", json!({
            "name": "Text300", "text": long, "split": "paragraphs", "block_chars": 300
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{text_300}");
        assert!(block_texts(&text_300["project"]).len() < block_texts(&text_100["project"]).len());
        assert!(block_texts(&text_300["project"]).iter().all(|text| text.chars().count() <= 300));
        assert_eq!(text_300["block_chars"], summary_for(&text_300["project"], 300));

        let (status, unset) = send(&app, post("/projects", json!({
            "name": "Default", "text": long, "split": "paragraphs"
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{unset}");
        assert!(unset.get("block_chars").is_none());
        let (status, explicit_400) = send(&app, post("/projects", json!({
            "name": "Default400", "text": long, "split": "paragraphs", "block_chars": 400
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{explicit_400}");
        assert_eq!(block_texts(&unset["project"]), block_texts(&explicit_400["project"]));
        assert_eq!(explicit_400["block_chars"], summary_for(&explicit_400["project"], 400));

        let token = "коротко Сверхдлинноеслово конец.";
        let (status, over) = send(&app, post("/projects", json!({
            "name": "Over", "text": token, "block_chars": 10
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{over}");
        assert_eq!(over["block_chars"]["limit"], 10);
        assert_eq!(over["block_chars"]["max"].as_u64(), Some("Сверхдлинноеслово".chars().count() as u64));
        assert_eq!(over["block_chars"]["over"], 1);

        let (status, blank) = send(&app, post("/projects", json!({
            "name": "Blank", "text": long, "split": "blank", "block_chars": 10
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{blank}");
        assert_eq!(block_texts(&blank["project"]), vec![long.trim().to_string()]);
        assert!(blank.get("block_chars").is_none());
        let (status, lines) = send(&app, post("/projects", json!({
            "name": "Lines", "text": "Первая строка.\nВторая строка.", "split": "lines", "block_chars": 3
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{lines}");
        assert_eq!(block_texts(&lines["project"]), vec!["Первая строка.".to_string(), "Вторая строка.".to_string()]);
        assert!(lines.get("block_chars").is_none());

        let (status, empty) = send(&app, post("/projects", json!({
            "name": "Empty", "text": "", "files": [{"name": "empty.txt", "text": ""}], "block_chars": 10
        }).to_string())).await;
        assert_eq!(status, StatusCode::OK, "{empty}");
        assert_eq!(block_texts(&empty["project"]), vec![String::new()]);
        assert_eq!(empty["block_chars"], json!({"limit": 10, "max": 0, "over": 0}));
        assert_eq!(project_ids(root.path()).len(), 9);
    }
}

/// POST /projects/from-subtitles (multipart `file`, `name`) — проект по таймкодам из SRT, VTT или ASS.
pub async fn from_subtitles(State(st): State<AppState>, mut multipart: axum::extract::Multipart) -> Response {
    let (mut name, mut file): (String, Option<(String, Vec<u8>)>) = (String::new(), None);
    while let Ok(Some(field)) = multipart.next_field().await {
        let field_name = field.name().unwrap_or("").to_string();
        let file_name = field.file_name().map(str::to_string);
        let data = match field.bytes().await {
            Ok(b) => b,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
        };
        if field_name == "name" {
            name = String::from_utf8_lossy(&data).trim().to_string();
        } else {
            file = Some((file_name.unwrap_or_else(|| "subtitles.srt".into()), data.to_vec()));
        }
    }
    let Some((file_name, bytes)) = file else { return refuse(StatusCode::BAD_REQUEST, "bad_request", "no file") };
    let ext = Path::new(&file_name).extension().and_then(|e| e.to_str()).unwrap_or("srt").to_ascii_lowercase();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let cues = crate::text::subimport::parse(&text, &ext);
    if cues.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "speech-subs-empty", t!("speech-subs-empty", name = file_name));
    }
    let title = if name.is_empty() { Path::new(&file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("subtitles").to_string() } else { name };
    let p = paths(&st);
    let done = joined(
        tokio::task::spawn_blocking(move || -> Result<(String, Value), String> {
            let project = sp::from_cues(&title, &cues, &t!("speech-narrator"));
            let pid = sp::new_id();
            crate::speech::save(&p.workspace, &pid, &project)?;
            Ok((pid, shown(&p, &project)))
        })
        .await,
    );
    match done {
        Ok(Ok((pid, project))) => Json(json!({ "project_id": pid, "project": project })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_request", e),
        Err(r) => r,
    }
}
