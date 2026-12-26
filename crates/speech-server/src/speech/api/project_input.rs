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
    let named = body.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty());
    if !key.is_empty() {
        if let Some((pid, project)) = keyed_project(&p.workspace, &key) {
            return Json(json!({ "project_id": pid, "project": shown(&p, &project), "existing": true })).into_response();
        }
    }
    let files: Vec<(String, String)> = body
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|f| Some((f.get("name")?.as_str()?.to_string(), f.get("text")?.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<(String, Value), String> {
        let narrator = t!("speech-narrator");
        let mut project = if let Some(id) = corpus_id.as_deref() {
            let name = if named { name } else { t!("speech-corpus-name") };
            if id == "ru_hard" {
                corpus::project(&name, &narrator)
            } else {
                corpus::optional_project(id, &name, &narrator)
                    .ok_or_else(|| t!("speech-corpus-unknown", corpus = id.to_string()))?
            }
        } else if !files.is_empty() {
            sp::from_files_split(&name, &files, &narrator, &split)
        } else if split == "markers" {
            sp::from_marked_text(&name, &text, &narrator)
        } else if split == "lines" {
            sp::from_lines(&name, &text, &narrator)
        } else if split == "blank" {
            sp::from_blank_lines(&name, &text, &narrator)
        } else {
            sp::from_text(&name, &text, &narrator)
        };
        sp::ensure_first_block(&mut project, &narrator);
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
        let pid = sp::new_id();
        crate::speech::save(&p.workspace, &pid, &project)?;
        Ok((pid, shown(&p, &project)))
    }))
    .await);
    match res {
        Ok(Ok((pid, project))) => Json(json!({ "project_id": pid, "project": project })).into_response(),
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

        // edit записывает проект при любом результате замыкания, поэтому все отказы должны произойти до него.
        crate::speech::edit(&p.workspace, &pid, |project| {
            if let Some(name) = name {
                project.name = name.to_string();
            }
            project.chapters = chapters;
            shown(&p, project)
        })
    }))
    .await);
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "bad_project", e),
        Err(r) => r,
    }
}

#[cfg(test)]
#[path = "project_input_tests.rs"]
mod project_input_tests;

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
