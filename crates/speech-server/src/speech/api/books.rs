use super::{
    joined, json, paths, refuse, shown, sp,
    AppState, AxPath, IntoResponse, Json, Response, State, StatusCode, Value,
};
use crate::app::PROJECT_CHANGED;
use crate::speech::book_operations::{full_uuid, BookOperation, BookWindow, Cancel, CANCELLED, IMPORT_HEADER};
use crate::speech::{book_import, book_rebuild};
use axum::extract::{FromRequest, Multipart, Request};
use percent_encoding::percent_decode_str;
use std::fs;
use std::path::Path;
use uuid::Uuid;

#[cfg(test)]
type Probe = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

fn import_dir(st: &AppState, id: &str) -> std::path::PathBuf {
    st.workspace.join(".imports").join(id)
}

impl BookWindow {
    pub(crate) fn project_changed() -> Response {
        let detail = match crate::i18n::language().language.as_str() {
            "ru" => "Проект изменился. Загрузите его заново и повторите операцию.",
            "es" => "El proyecto ha cambiado. Vuelve a cargarlo e inténtalo de nuevo.",
            "fr" => "Le projet a changé. Rechargez-le et réessayez.",
            "pt" => "O projeto mudou. Recarregue-o e tente novamente.",
            "zh" => "项目已更改。请重新加载项目并重试。",
            "tr" => "Proje değişti. Projeyi yeniden yükleyip tekrar deneyin.",
            _ => "The project changed. Reload it and try again.",
        };
        refuse(StatusCode::CONFLICT, PROJECT_CHANGED, detail)
    }

    pub(crate) fn forbidden() -> Response {
        let detail = match crate::i18n::language().language.as_str() {
            "ru" => "Управлять импортом книги можно только из окна студии, в котором он начат.",
            "es" => "Solo puedes controlar la importación del libro desde la ventana del estudio donde la iniciaste.",
            "fr" => "Seule la fenêtre du studio où vous avez lancé l’importation du livre permet de la contrôler.",
            "pt" => "Só é possível controlar a importação do livro na janela do estúdio em que ela foi iniciada.",
            "zh" => "只能在启动图书导入的工作室窗口中管理此操作。",
            "tr" => "Kitap içe aktarma işlemini yalnızca başlattığınız stüdyo penceresinden yönetebilirsiniz.",
            _ => "You can only control a book import from the studio window where you started it.",
        };
        refuse(StatusCode::FORBIDDEN, "forbidden", detail)
    }
}

fn owner(request: &Request) -> Result<Uuid, Response> {
    if crate::app::agent::by_agent(request.headers()) {
        return Err(BookWindow::forbidden());
    }
    let BookWindow(window) = *request.extensions().get::<BookWindow>().ok_or_else(BookWindow::forbidden)?;
    let actor = crate::app::current_actor();
    if actor.strip_prefix("window:").and_then(full_uuid) != Some(window) {
        return Err(BookWindow::forbidden());
    }
    Ok(window)
}

fn invalid_operation_id() -> Response {
    let detail = match crate::i18n::language().language.as_str() {
        "ru" => "Укажите один идентификатор операции импорта книги в формате UUID.",
        "es" => "Indica un único identificador de la operación de importación del libro en formato UUID.",
        "fr" => "Indiquez un seul identifiant au format UUID pour l’importation du livre.",
        "pt" => "Informe um único identificador da operação de importação do livro no formato UUID.",
        "zh" => "请提供一个 UUID 格式的图书导入操作标识符。",
        "tr" => "Kitap içe aktarma işlemi için UUID biçiminde tek bir tanımlayıcı belirtin.",
        _ => "Provide exactly one book import operation ID in UUID format.",
    };
    refuse(StatusCode::BAD_REQUEST, "bad_request", detail)
}

fn start(st: &AppState, request: &Request) -> Result<BookOperation, Response> {
    let operation = if request.headers().contains_key(IMPORT_HEADER) {
        let window = owner(request)?;
        let mut values = request.headers().get_all(IMPORT_HEADER).into_iter();
        let id = values.next().and_then(|value| value.to_str().ok()).and_then(full_uuid);
        let Some(id) = id.filter(|id| *id != window && values.next().is_none()) else {
            return Err(invalid_operation_id());
        };
        st.book_operations.start_for(id, window)
    } else {
        st.book_operations.start(None)
    };
    operation.ok_or_else(|| refuse(StatusCode::CONFLICT, "book-import-active", t!("book-import-active")))
}

pub async fn cancel_book_import(
    State(st): State<AppState>,
    path: Result<AxPath<String>, axum::extract::rejection::PathRejection>,
    request: Request,
) -> Response {
    let window = match owner(&request) {
        Ok(window) => window,
        Err(response) => return response,
    };
    let Some(id) = path.ok().and_then(|AxPath(id)| full_uuid(&id)) else {
        return invalid_operation_id();
    };
    match st.book_operations.cancel_for(id, window) {
        Cancel::Accepted => Json(json!({ "cancelled": true })).into_response(),
        Cancel::Committing => refuse(StatusCode::CONFLICT, "book-import-committing", t!("book-import-committing")),
        Cancel::Missing => refuse(StatusCode::NOT_FOUND, "book-import-missing", t!("book-import-missing")),
    }
}

fn book_error(error: String) -> Response {
    match error.as_str() {
        CANCELLED => refuse(StatusCode::CONFLICT, CANCELLED, t!("book-import-cancelled")),
        "book-invalid-selection" => refuse(StatusCode::BAD_REQUEST, "book-invalid-selection", t!("book-invalid-selection")),
        message if message.starts_with(PROJECT_CHANGED) => BookWindow::project_changed(),
        _ => refuse(StatusCode::BAD_REQUEST, "book-refused", error),
    }
}

fn in_new_directory(dir: &Path, publish: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    // Only a directory created exclusively by this call belongs to the failed publication.
    fs::create_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if let Err(error) = publish() {
        return match fs::remove_dir_all(dir) {
            Ok(()) => Err(error),
            Err(cause) => Err(format!("{error}; {}: {cause}", dir.display())),
        };
    }
    Ok(())
}

fn invalid_file_field() -> Response {
    let detail = match crate::i18n::language().language.as_str() {
        "ru" => "Передайте ровно один файл книги в поле «file».",
        "es" => "Envía un solo archivo de libro en el campo «file».",
        "fr" => "Envoyez un seul fichier de livre dans le champ « file ».",
        "pt" => "Envie um único arquivo de livro no campo “file”.",
        "zh" => "请在“file”字段中上传且仅上传一个图书文件。",
        "tr" => "“file” alanında yalnızca bir kitap dosyası gönderin.",
        _ => "Send exactly one book file in the “file” field.",
    };
    refuse(StatusCode::BAD_REQUEST, "bad_request", detail)
}

async fn upload(request: Request, st: &AppState, op: &BookOperation) -> Result<(String, Vec<u8>), Response> {
    let mut multipart = Multipart::from_request(request, st).await.map_err(IntoResponse::into_response)?;
    let bad = |message: String| refuse(StatusCode::BAD_REQUEST, "bad_request", message);
    let mut got = None;
    while let Some(mut field) = multipart.next_field().await.map_err(|e| bad(e.to_string()))? {
        if field.name() != Some("file") || got.is_some() {
            return Err(invalid_file_field());
        }
        let name = field.file_name().unwrap_or("book.txt").to_string();
        let mut bytes = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(|e| bad(e.to_string()))? {
            op.check().map_err(book_error)?;
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Err(bad(t!("book-empty", name = name)));
        }
        got = Some((name, bytes));
    }
    got.ok_or_else(invalid_file_field)
}

/// POST /books/preview (multipart `file`) — разобрать книгу и показать структуру до синтеза: главы с длиной,
/// началом текста, оценкой длительности и пометкой «пропустить» (обложка, титул, оглавление).
pub async fn book_preview(State(st): State<AppState>, request: Request) -> Response {
    let op = match start(&st, &request) {
        Ok(op) => op,
        Err(response) => return response,
    };
    #[cfg(test)]
    let probe = request.extensions().get::<Probe>().cloned();
    let (name, bytes) = tokio::select! {
        _ = op.cancelled() => return book_error(CANCELLED.into()),
        result = upload(request, &st, &op) => match result {
            Ok(file) => file,
            Err(response) => return response,
        },
    };
    let id = sp::new_id();
    let dir = import_dir(&st, &id);
    // The XHR can disconnect before the window's cancel POST arrives.
    // Unlike an apply, a preview has no consumer once this future is gone.
    let (connection, _request_alive) = tokio::sync::oneshot::channel::<()>();
    let done = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        let check = || {
            if connection.is_closed() { return Err(CANCELLED.to_owned()); }
            op.check()
        };
        let book = book_import::parse_with_cancel(&name, &bytes, &|| {
            #[cfg(test)]
            if let Some(probe) = &probe { probe("parse"); }
            check()
        })?;
        let lang = book.lang.split(['-', '_']).next().unwrap_or("").to_lowercase();
        let cps = dub_core::fit::table_cps(if lang.is_empty() { "ru" } else { &lang });
        let mut chapters = Vec::with_capacity(book.chapters.len());
        for (i, c) in book.chapters.iter().enumerate() {
            check()?;
            chapters.push(json!({
                "index": i, "title": c.title, "chars": c.text.chars().count(),
                "est_secs": dub_core::fit::estimate(&c.text, cps),
                "head": c.text.chars().take(240).collect::<String>(), "skip": c.skip
            }));
        }
        let names: Vec<Value> = book_import::names(&book.chapters, 3, 40).into_iter()
            .map(|(name, n)| json!({ "name": name, "count": n })).collect();
        check()?;
        let data = serde_json::to_vec(&book).map_err(|e| e.to_string())?;
        check()?;
        op.commit()?;
        #[cfg(test)]
        if let Some(probe) = &probe { probe("commit"); }
        fs::create_dir_all(dir.parent().expect("imports directory")).map_err(|e| e.to_string())?;
        in_new_directory(&dir, || {
            if let Some((cover, mime)) = &book.cover {
                let ext = if mime.contains("png") { "png" } else { "jpg" };
                fs::write(dir.join(format!("cover.{ext}")), cover).map_err(|e| e.to_string())?;
            }
            fs::write(dir.join("book.json"), data).map_err(|e| e.to_string())
        })?;
        Ok(json!({ "id": id, "title": book.title, "author": book.author, "lang": lang,
            "cover": book.cover.is_some(), "chapters": chapters, "removed": book.removed, "names": names }))
    })).await);
    match done {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => book_error(e),
        Err(r) => r,
    }
}

fn invalid_book_id() -> Response {
    let detail = match crate::i18n::language().language.as_str() {
        "ru" => "Неверный идентификатор книги или проекта.",
        "es" => "El identificador del libro o del proyecto no es válido.",
        "fr" => "L’identifiant du livre ou du projet est incorrect.",
        "pt" => "O identificador do livro ou do projeto é inválido.",
        "zh" => "图书或项目标识符无效。",
        "tr" => "Kitap veya proje kimliği geçersiz.",
        _ => "Invalid book or project ID.",
    };
    refuse(StatusCode::BAD_REQUEST, "bad_request", detail)
}

/// GET /books/{id}/chapters/{index} — полный текст главы для правки в предпросмотре.
pub async fn book_chapter(State(st): State<AppState>, AxPath((id, index)): AxPath<(String, usize)>) -> Response {
    if !sp::is_pid(&id) {
        return invalid_book_id();
    }
    let path = import_dir(&st, &id).join("book.json");
    let book: Result<crate::speech::book_import::Book, String> = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
    let Some(book) = book.ok() else {
        return refuse(StatusCode::NOT_FOUND, "no_chapter", format!("{id}/{index}"));
    };
    let Some(chapter) = book.chapters.get(index) else {
        return refuse(StatusCode::NOT_FOUND, "no_chapter", format!("{id}/{index}"));
    };
    let removals: Vec<&book_import::Removal> = book
        .removals
        .iter()
        .filter(|stored| stored.chapter == index)
        .map(|stored| &stored.removal)
        .collect();
    Json(json!({ "title": chapter.title, "text": chapter.text, "removals": removals })).into_response()
}

#[derive(serde::Deserialize)]
pub struct BookChoice {
    index: usize,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct FromBook {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    voice: Option<String>,
    chapters: Vec<BookChoice>,
    /// The book's names go into the project's dictionary as rules to check, so their stress can be set.
    #[serde(default)]
    names: Vec<String>,
    /// Direct speech (a dialogue dash, quotations) apart from the author's words, under its own speaker.
    #[serde(default)]
    dialogue: bool,
    /// A project to rebuild from the edited book instead of making a new one: unchanged paragraphs keep their blocks.
    #[serde(default)]
    into: Option<String>,
    // Preserve duplicate rev keys for localized validation. Serde still
    // checks all ordinary fields, including duplicates, at extraction.
    #[serde(flatten, deserialize_with = "body_revisions")]
    revisions: Vec<Value>,
    /// With `into`: only count what the rebuild keeps, adds and drops.
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    summary_only: bool,
    /// Paragraph target in Unicode scalar values for newly made blocks; absent uses `BLOCK_CHARS`.
    #[serde(default)]
    block_chars: Option<Value>,
}

fn body_revisions<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Vec<Value>, D::Error> {
    struct Revisions;
    impl<'de> serde::de::Visitor<'de> for Revisions {
        type Value = Vec<Value>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a book request object")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut revisions = Vec::new();
            while let Some(key) = map.next_key::<String>()? {
                if key == "rev" {
                    revisions.push(map.next_value::<Value>()?);
                } else {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(revisions)
        }
    }
    source.deserialize_map(Revisions)
}

fn invalid_revision() -> Response {
    let detail = match crate::i18n::language().language.as_str() {
        "ru" => "Укажите одну ревизию в заголовке x-project-rev или параметре rev: целое число от 0 до 9007199254740991.",
        "es" => "Indica una sola revisión en la cabecera x-project-rev o el parámetro rev: un entero de 0 a 9007199254740991.",
        "fr" => "Indiquez une seule révision dans l’en-tête x-project-rev ou le paramètre rev : un entier de 0 à 9007199254740991.",
        "pt" => "Informe uma única revisão no cabeçalho x-project-rev ou no parâmetro rev: um inteiro de 0 a 9007199254740991.",
        "zh" => "请仅在 x-project-rev 请求头或 rev 参数中指定一次修订号，值为 0 至 9007199254740991 的整数。",
        "tr" => "x-project-rev başlığında veya rev parametresinde tek bir sürüm belirtin: 0 ile 9007199254740991 arasında bir tam sayı.",
        _ => "Specify one revision in the x-project-rev header or rev parameter: an integer from 0 to 9007199254740991.",
    };
    refuse(StatusCode::BAD_REQUEST, "invalid_revision", detail)
}

fn requested_revision(request: &Request) -> Result<Option<u64>, ()> {
    let mut expected = None;
    let mut accept = |bytes: &[u8]| {
        if expected.is_some() || !bytes.iter().all(u8::is_ascii_digit) {
            return Err(());
        }
        let value = std::str::from_utf8(bytes).map_err(|_| ())?.parse::<u64>().map_err(|_| ())?;
        if value > (1 << 53) - 1 {
            return Err(());
        }
        expected = Some(value);
        Ok(())
    };
    for header in request.headers().get_all("x-project-rev") {
        accept(header.as_bytes())?;
    }
    if let Some(query) = request.uri().query() {
        for field in query.split('&') {
            let (key, value) = field.split_once('=').unwrap_or((field, ""));
            if percent_decode_str(key).eq(b"rev".iter().copied()) {
                accept(&percent_decode_str(value).collect::<Vec<_>>())?;
            }
        }
    }
    Ok(expected)
}

fn add_names(project: &mut sp::SpeechProject, names: &[String], op: &BookOperation) -> Result<(), String> {
    for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        op.check()?;
        if !project.dictionary.iter().any(|entry| entry.find == name) {
            project.dictionary.push(crate::text::pron_dict::Entry {
                id: crate::text::pron_dict::new_id(), find: name.to_string(), say: name.to_string(),
                note: t!("book-name-note"), source: "book".into(), ..Default::default()
            });
        }
    }
    Ok(())
}

fn remove_preview(src: &Path) -> std::io::Result<()> {
    for name in ["book.json", "cover.jpg", "cover.png"] {
        match fs::remove_file(src.join(name)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            result => result?,
        }
    }
    fs::remove_dir(src)
}

/// POST /projects/from-book — проект из выбранных глав (с правками окна): глава книги — глава проекта.
pub async fn from_book(State(st): State<AppState>, request: Request) -> Response {
    let op = match start(&st, &request) {
        Ok(op) => op,
        Err(response) => return response,
    };
    #[cfg(test)]
    let probe = request.extensions().get::<Probe>().cloned();
    let revision = requested_revision(&request);
    let req = tokio::select! {
        _ = op.cancelled() => return book_error(CANCELLED.into()),
        result = Json::<FromBook>::from_request(request, &st) => match result {
            Ok(Json(req)) => req,
            Err(rejection) => return rejection.into_response(),
        },
    };
    if !sp::is_pid(&req.id) || req.into.as_deref().is_some_and(|pid| !sp::is_pid(pid)) {
        return invalid_book_id();
    }
    let expected = match (&req.into, revision, req.revisions.as_slice()) {
        (_, _, [_, _, ..]) => return invalid_revision(),
        (None, _, _) => None,
        (Some(_), Ok(value), []) => value,
        (Some(_), Ok(None), [value]) => match value.as_u64() {
            Some(rev) if rev <= (1 << 53) - 1 => Some(rev),
            _ => return invalid_revision(),
        },
        _ => return invalid_revision(),
    };
    let block_chars = match sp::parse_block_chars(req.block_chars.as_ref()) {
        Ok(value) => value,
        Err(detail) => return refuse(StatusCode::BAD_REQUEST, "speech-block-chars-invalid", detail),
    };
    let src = import_dir(&st, &req.id);
    let p = paths(&st);
    let operations = st.book_operations.clone();
    let done = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        #[cfg(test)]
        let shown = |paths: &super::SpeechPaths, pid: &str, project: &sp::SpeechProject| {
            if let Some(probe) = &probe { probe("shown"); }
            shown(paths, pid, project)
        };
        op.check()?;
        let bytes = fs::read(src.join("book.json")).map_err(|e| e.to_string())?;
        let book: book_import::Book = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        book_rebuild::validate_indices(book.chapters.len(), req.chapters.iter().map(|choice| choice.index))?;
        let mut chapters = Vec::with_capacity(req.chapters.len());
        for choice in req.chapters {
            op.check()?;
            let chapter = &book.chapters[choice.index];
            chapters.push(book_rebuild::NewChapter {
                title: choice.title.unwrap_or_else(|| chapter.title.clone()),
                text: choice.text.unwrap_or_else(|| chapter.text.clone()),
            });
        }
        let narrator = t!("speech-narrator");
        let lines = t!("speech-lines");
        let dialogue = req.dialogue.then_some(lines.as_str());
        let (mut answer, project) = if let Some(pid) = &req.into {
            let dir = p.workspace.join(pid);
            let check_revision = || {
                op.check()?;
                let current = crate::app::project_revision_at(&dir)?;
                if expected.is_some_and(|base| base != current) {
                    return Err(PROJECT_CHANGED.to_owned());
                }
                Ok(current)
            };
            let rebuild = |old: &sp::SpeechProject| {
                book_rebuild::rebuild_with_cancel_limit(old, &chapters, &narrator, dialogue, block_chars, &|| {
                    #[cfg(test)]
                    if let Some(probe) = &probe { probe("rebuild"); }
                    op.check()
                })
            };
            if req.dry_run {
                let old = super::read_document(&p.workspace, pid, false, |text, _, plan| {
                    #[cfg(test)]
                    if let Some(probe) = &probe { probe("snapshot"); }
                    check_revision()?;
                    let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
                    if value.get("kind").and_then(Value::as_str) != Some(sp::KIND) {
                        return Err(format!("project {pid} is not a speech project"));
                    }
                    let mut old = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    crate::speech::storage::attach_verified_dictionary(&dir, &mut old, plan)?;
                    Ok(Some(old))
                })?.ok_or_else(|| t!("project-missing", pid = pid.to_string()))?;
                let (_, stats, summary) = rebuild(&old)?;
                op.commit()?;
                #[cfg(test)]
                if let Some(probe) = &probe { probe("commit"); }
                let mut answer = json!({ "project_id": pid, "stats": stats });
                if let Some(summary) = summary {
                    answer["block_chars"] = json!(summary);
                }
                return Ok(answer);
            }
            #[cfg(test)]
            if let Some(probe) = &probe { probe("writer"); }
            let boundary = operations.rebuild_boundary(pid);
            let mut published = boundary.blocking_write();
            op.check()?;
            let backups = dir.join("backups");
            let mut created_directory = false;
            let mut written_backup = None;
            let mut apply = || crate::speech::storage::try_edit(&p.workspace, pid, |old| {
                let base = check_revision()?;
                let (mut project, stats, summary) = rebuild(old)?;
                add_names(&mut project, &req.names, &op)?;
                crate::speech::validate(&project)?;
                op.check()?;
                let snapshot = serde_json::to_vec_pretty(old).map_err(|e| e.to_string())?;
                let backup = backups.join(format!("project-{}-{}.json", sp::now(), sp::new_id()));
                op.commit()?;
                #[cfg(test)]
                if let Some(probe) = &probe { probe("commit"); }
                match fs::create_dir(&backups) {
                    Ok(()) => created_directory = true,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && backups.is_dir() => {}
                    Err(e) => return Err(format!("{}: {e}", backups.display())),
                }
                crate::platform::fs::write_atomic(&backup, &snapshot)?;
                written_backup = Some(backup.clone());
                *old = project;
                let mut answer = json!({ "project_id": pid, "stats": stats, "backup": backup.to_string_lossy() });
                if let Some(summary) = summary {
                    answer["block_chars"] = json!(summary);
                }
                Ok((base, answer, (!req.summary_only).then(|| old.clone())))
            });
            let result = match expected {
                Some(base) => crate::app::with_exact_project_revision(base, apply),
                None => apply(),
            };
            // try_edit saves after its callback returns. Only a published
            // candidate keeps this backup; never remove a pre-existing directory.
            let (base, answer, project) = result.map_err(|mut error| {
                if let Some(path) = written_backup {
                    if let Err(cause) = fs::remove_file(&path) {
                        error.push_str(&format!("; {}: {cause}", path.display()));
                    }
                }
                if created_directory {
                    if let Err(cause) = fs::remove_dir(&backups) {
                        error.push_str(&format!("; {}: {cause}", backups.display()));
                    }
                }
                error
            })?;
            *published = base + 1;
            (answer, project)
        } else {
            let mut project = sp::SpeechProject {
                name: req.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| book.title.clone()),
                created: sp::now(), ..Default::default()
            };
            project.settings.voice = req.voice;
            let lang = book.lang.split(['-', '_']).next().unwrap_or("").to_lowercase();
            if crate::engines::get(&project.settings.engine).is_some_and(|e| e.languages.contains(&lang.as_str())) {
                project.settings.lang = lang;
            }
            for chapter in chapters {
                op.check()?;
                let blocks = sp::blocks_of_with_limit_and_check(
                    &chapter.text,
                    &narrator,
                    dialogue,
                    block_chars.unwrap_or(sp::BLOCK_CHARS),
                    &|| op.check(),
                )?;
                project.chapters.push(sp::Chapter { id: sp::new_id(), title: chapter.title, blocks });
            }
            let mut cover = None;
            for file in ["cover.jpg", "cover.png"] {
                if src.join(file).try_exists().map_err(|e| e.to_string())? {
                    cover = Some(file);
                    break;
                }
            }
            project.book = Some(sp::BookMeta { title: book.title, author: book.author, cover: cover.map(str::to_string) });
            add_names(&mut project, &req.names, &op)?;
            crate::speech::validate(&project)?;
            let summary = block_chars.map(|limit| sp::block_chars_summary(project.blocks(), limit));
            let pid = sp::new_id();
            let dst = p.workspace.join(&pid);
            #[cfg(test)]
            if let Some(probe) = &probe { probe("create"); }
            op.commit()?;
            #[cfg(test)]
            if let Some(probe) = &probe { probe("commit"); }
            in_new_directory(&dst, || {
                if let Some(file) = cover {
                    fs::copy(src.join(file), dst.join(file)).map_err(|e| e.to_string())?;
                }
                crate::speech::save(&p.workspace, &pid, &project)
            })?;
            let mut answer = json!({ "project_id": pid });
            if let Some(summary) = summary {
                answer["block_chars"] = json!(summary);
            }
            (answer, (!req.summary_only).then_some(project))
        };
        // Cleanup after publication cannot turn a saved project into a retryable failure.
        if let Err(error) = remove_preview(&src) {
            tracing::warn!("committed book preview cleanup failed: {error}");
        }
        if let Some(project) = project {
            let pid = answer["project_id"].as_str().ok_or("missing project id")?;
            answer["project"] = shown(&p, pid, &project);
        }
        Ok(answer)
    })).await);
    match done {
        Ok(Ok(answer)) => Json(answer).into_response(),
        Ok(Err(e)) => book_error(e),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::header;
    use axum::Router;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{mpsc, Arc, Mutex};
    use tower::ServiceExt;

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";
    const PREVIEW: &str = "/books/preview";
    const IMPORT: &str = "/projects/from-book";
    const FORM: &str = "multipart/form-data; boundary=book";
    const FILE: &str = "--book\r\nContent-Disposition: form-data; name=\"file\"; filename=\"story.txt\"\r\n\r\nFirst page.\r\n--book--\r\n";

    fn post(path: &str, body: impl Into<Body>) -> Request {
        axum::http::Request::post(path)
            .header(header::HOST, "localhost:8797")
            .header(header::CONTENT_TYPE, if path == PREVIEW { FORM } else { "application/json" })
            .body(body.into()).unwrap()
    }

    fn get(path: &str) -> Request {
        axum::http::Request::get(path)
            .header(header::HOST, "localhost:8797")
            .body(Body::empty())
            .unwrap()
    }

    fn upload(name: &str, bytes: &[u8]) -> Request {
        let mut body = format!(
            "--book\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n--book--\r\n");
        post(PREVIEW, Body::from(body))
    }

    fn epub_fixture(xhtml: &str) -> Vec<u8> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let ncx = r#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
            <head><meta name="dtb:uid" content="book-removals"/></head><docTitle><text>Книга</text></docTitle>
            <navMap>
                <navPoint id="p1" playOrder="1"><navLabel><text>Первая</text></navLabel><content src="book.xhtml#one"/></navPoint>
                <navPoint id="p2" playOrder="2"><navLabel><text>Вторая</text></navLabel><content src="book.xhtml#two"/></navPoint>
            </navMap></ncx>"#;
        let container = r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
            <rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:identifier id="uid">book-removals</dc:identifier><dc:title>Книга</dc:title><dc:language>ru</dc:language>
            </metadata>
            <manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
                <item id="book" href="book.xhtml" media-type="application/xhtml+xml"/></manifest>
            <spine toc="ncx"><itemref idref="book"/></spine></package>"#;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (path, data) in [
            ("mimetype", "application/epub+zip"),
            ("META-INF/container.xml", container),
            ("content.opf", opf),
            ("toc.ncx", ncx),
            ("book.xhtml", xhtml),
        ] {
            zip.start_file(path, options).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn restore_chapter(chapter: &Value) -> String {
        let chars: Vec<char> = chapter["text"].as_str().unwrap().chars().collect();
        let mut removals: Vec<&Value> = chapter["removals"].as_array().unwrap().iter().collect();
        removals.sort_by_key(|removal| {
            (
                removal["offset"].as_u64().unwrap(),
                removal["order"].as_u64().unwrap(),
            )
        });
        let mut out = String::new();
        let mut next = 0;
        for at in 0..=chars.len() {
            while next < removals.len()
                && removals[next]["offset"].as_u64() == Some(at as u64)
            {
                out.push_str(removals[next]["text"].as_str().unwrap());
                next += 1;
            }
            if let Some(ch) = chars.get(at) {
                out.push(*ch);
            }
        }
        assert_eq!(next, removals.len());
        out
    }

    fn window(mut request: Request, owner: &str, id: Option<Uuid>) -> Request {
        let headers = request.headers_mut();
        headers.insert(header::ORIGIN, "http://localhost:5173".parse().unwrap());
        headers.insert("x-speech-window", owner.parse().unwrap());
        if let Some(id) = id {
            headers.insert(IMPORT_HEADER, id.to_string().parse().unwrap());
        }
        request
    }

    fn cancel(id: Uuid, owner: &str) -> Request {
        window(post(&format!("/books/imports/{id}/cancel"), ""), owner, None)
    }

    async fn json_response(response: Response, status: u16) -> Value {
        let actual = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(actual.as_u16(), status, "{}", String::from_utf8_lossy(&bytes));
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        if status >= 400 {
            assert!(value["detail"].as_str().is_some_and(|detail| !detail.trim().is_empty()));
        }
        value
    }

    async fn send(api: &Router, request: Request, status: u16) -> Value {
        json_response(api.clone().oneshot(request).await.unwrap(), status).await
    }

    async fn paused(api: &Router, mut request: Request, point: &'static str)
        -> (mpsc::Sender<()>, tokio::task::JoinHandle<Response>)
    {
        let reached = Arc::new(tokio::sync::Notify::new());
        let signal = reached.clone();
        let (release, wait) = mpsc::channel();
        let gate = Mutex::new(Some(wait));
        let probe: Probe = Arc::new(move |stage| {
            if point == "writer" { assert_ne!(stage, "shown"); }
            if stage == point {
                if let Some(wait) = gate.lock().unwrap().take() {
                    signal.notify_one();
                    wait.recv().unwrap();
                }
            }
        });
        request.extensions_mut().insert(probe);
        let api = api.clone();
        let mut pending = tokio::spawn(async move { api.oneshot(request).await.unwrap() });
        tokio::select! {
            _ = reached.notified() => (release, pending),
            result = &mut pending => panic!("{point} not reached: {result:?}"),
        }
    }

    async fn wait_for_release(st: &AppState, id: Uuid) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while st.book_operations.start(Some(id)).is_none() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
    }

    fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut snapshot = BTreeMap::new();
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                snapshot.extend(tree(&path));
                snapshot.insert(path, Vec::new());
            } else {
                snapshot.insert(path.clone(), fs::read(path).unwrap());
            }
        }
        snapshot
    }

    fn voiced(st: &AppState, pid: &str) {
        let mut project = crate::speech::from_text("Original", "First page.", "Ada");
        let block = &mut project.chapters[0].blocks[0];
        block.takes.push(sp::Take { n: 1, file: "one.wav".into(), ..Default::default() });
        block.active = Some(1);
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: "one".into(), find: "Ada".into(), say: "Original".into(), ..Default::default()
        });
        crate::speech::save(&st.workspace, pid, &project).unwrap();
        let takes = st.workspace.join(pid).join("takes");
        fs::create_dir(&takes).unwrap();
        fs::write(takes.join("one.wav"), b"RIFF").unwrap();
    }

    async fn cached(api: &Router) -> String {
        send(api, post(PREVIEW, FILE), 200).await["id"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn malformed_bodies_and_ids_never_publish_or_keep_a_registration() {
        if !crate::mcp::isolated_test("speech::api::books::tests::malformed_bodies_and_ids_never_publish_or_keep_a_registration") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let before = tree(&st.workspace);
        let id = Uuid::new_v4();
        let legacy = st.book_operations.start(Some(id)).unwrap();
        assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
        legacy.commit().unwrap();
        assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
        drop(legacy);
        for path in [PREVIEW, IMPORT] {
            for invalid in ["", "cached", &id.simple().to_string(), A] {
                let mut request = window(post(path, ""), A, None);
                request.headers_mut().insert(IMPORT_HEADER, invalid.parse().unwrap());
                assert_eq!(send(&api, request, 400).await["error"], "bad_request");
            }
            let mut duplicate = window(post(path, ""), A, Some(id));
            duplicate.headers_mut().append(IMPORT_HEADER, id.to_string().parse().unwrap());
            assert_eq!(send(&api, duplicate, 400).await["error"], "bad_request");
        }
        for body in [
            FILE.replace("First page.", ""),
            FILE.replace("name=\"file\"", "name=\"other\""),
            FILE.replace("--book--", "--book"),
            FILE.replace("--book--\r\n", FILE),
            FILE.replace("--book--", "--book\r\nbroken"),
        ] {
            let result = send(&api, window(post(PREVIEW, body), A, Some(id)), 400).await;
            assert_eq!(result["error"], "bad_request");
            assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
        }
        let mut request = window(post(PREVIEW, FILE), A, Some(id));
        request.headers_mut().remove(header::CONTENT_TYPE);
        assert_eq!(api.clone().oneshot(request).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let bad_json = window(post(IMPORT, "{"), A, Some(id));
        assert_eq!(api.clone().oneshot(bad_json).await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
        let invalid = window(post("/books/imports/not-an-id/cancel", ""), A, None);
        assert_eq!(send(&api, invalid, 400).await["error"], "bad_request");
        assert_eq!(tree(&st.workspace), before);

        let mut invalid_fields = std::collections::HashSet::new();
        let mut empty_files = std::collections::HashSet::new();
        for lang in crate::i18n::LANGUAGES {
            crate::i18n::set_language(lang).unwrap();
            let mut details = std::collections::HashSet::new();
            for body in [
                "--book--\r\n".to_owned(),
                FILE.replace("name=\"file\"", "name=\"other\""),
                FILE.replace("--book--\r\n", FILE),
            ] {
                let result = send(&api, window(post(PREVIEW, body), A, Some(id)), 400).await;
                assert_eq!(result["error"], "bad_request");
                let detail = result["detail"].as_str().unwrap();
                assert!(detail.contains("file"));
                details.insert(detail.to_owned());
                assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
            }
            assert_eq!(details.len(), 1);
            assert!(invalid_fields.insert(details.into_iter().next().unwrap()), "{lang}");
            let empty = window(post(PREVIEW, FILE.replace("First page.", "")), A, Some(id));
            let result = send(&api, empty, 400).await;
            assert_eq!(result["error"], "bad_request");
            assert_eq!(result["detail"], t!("book-empty", name = "story.txt".to_string()));
            assert!(empty_files.insert(result["detail"].as_str().unwrap().to_owned()), "{lang}");
            assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
            assert_eq!(tree(&st.workspace), before);
        }
    }

    async fn reject_spoofs(api: &Router, path: &str, id: Uuid) {
        let path_cancel = format!("/books/imports/{id}/cancel");
        for (route, operation) in [(path, Some(id)), (path_cancel.as_str(), None)] {
            for (key, value, append) in [
                ("origin", None, false),
                ("origin", Some("://localhost"), false),
                ("origin", Some("1http://localhost"), false),
                ("origin", Some("ht tp://localhost"), false),
                ("origin", Some("http://localhost/"), false),
                ("origin", Some("http://localhost:99999"), false),
                ("origin", Some("http://user@localhost"), false),
                ("origin", Some("https://outside.test"), false),
                ("origin", Some("http://localhost"), true),
                ("host", Some("example.org"), false),
                ("host", None, false),
                ("x-speech-window", None, false),
                ("x-speech-window", Some(""), false),
                ("x-speech-window", Some("tab"), false),
                ("x-speech-window", Some(A), true),
                ("x-speech-agent", Some("1"), false),
            ] {
                let mut request = window(post(route, "{}"), A, operation);
                let headers = request.headers_mut();
                headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
                if !append { headers.remove(key); }
                if let Some(value) = value { headers.append(key, value.parse().unwrap()); }
                let response = api.clone().oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN, "{route}: {key}");
                let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                let text = String::from_utf8_lossy(&bytes);
                assert!(!text.contains(A) && !text.contains(&id.to_string()));
                let refusal: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(refusal["error"], "forbidden");
                assert!(refusal["detail"].as_str().is_some_and(|detail| !detail.trim().is_empty()));
            }
        }
        let forged = window(post(&format!("{path_cancel}?window={A}&x-speech-window={A}"),
            json!({"window":A,"x-speech-window":A}).to_string()), B, None);
        let missing = send(api, forged, 404).await;
        assert_eq!(missing["error"], "book-import-missing");
        assert!(!missing.to_string().contains(&id.to_string()));
        let duplicate = window(post(path, ""), B, Some(id));
        assert_eq!(send(api, duplicate, 409).await["error"], "book-import-active");
    }

    #[tokio::test]
    async fn only_the_owner_can_cancel_before_publication() {
        if !crate::mcp::isolated_test("speech::api::books::tests::only_the_owner_can_cancel_before_publication") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        voiced(&st, "story");
        for (path, point, into, dry) in [
            (PREVIEW, "parse", None, false),
            (IMPORT, "create", None, false),
            (IMPORT, "rebuild", Some("story"), true),
            (IMPORT, "rebuild", Some("story"), false),
        ] {
            let make = |cache: &str| if path == PREVIEW {
                post(path, FILE)
            } else {
                post(path, json!({"id":cache,"chapters":[{"index":0}],"into":into,"dry_run":dry,"summary_only":true}).to_string())
            };
            let cache = cached(&api).await;
            let second = cached(&api).await;
            let before = tree(&st.workspace);
            let a = Uuid::new_v4();
            let b = Uuid::new_v4();
            let (release_a, pending_a) = paused(&api, window(make(&cache), A, Some(a)), point).await;
            // The second apply waits outside the shared Speech writer.
            let second_point = if into.is_some() && !dry { "writer" } else { point };
            let (release_b, pending_b) = paused(&api, window(make(&second), B, Some(b)), second_point).await;
            assert_eq!(st.book_operations.cancel(a), Cancel::Missing);
            reject_spoofs(&api, path, a).await;
            assert_eq!(send(&api, cancel(b, A), 404).await["error"], "book-import-missing");
            assert_eq!(send(&api, cancel(a, A), 200).await, json!({"cancelled":true}));
            assert!(st.book_operations.start(Some(a)).is_none());
            release_a.send(()).unwrap();
            assert_eq!(json_response(pending_a.await.unwrap(), 409).await["error"], CANCELLED);
            assert_eq!(send(&api, cancel(a, A), 404).await["error"], "book-import-missing");
            assert_eq!(tree(&st.workspace), before);
            release_b.send(()).unwrap();
            json_response(pending_b.await.unwrap(), 200).await;
            assert_eq!(send(&api, cancel(b, B), 404).await["error"], "book-import-missing");

            let next = Uuid::new_v4();
            let (finish, committed) = paused(&api, window(make(&cache), A, Some(next)), "commit").await;
            assert_eq!(send(&api, cancel(a, A), 404).await["error"], "book-import-missing");
            assert_eq!(send(&api, cancel(next, B), 404).await["error"], "book-import-missing");
            assert_eq!(send(&api, cancel(next, A), 409).await["error"], "book-import-committing");
            finish.send(()).unwrap();
            json_response(committed.await.unwrap(), 200).await;
            assert_eq!(send(&api, cancel(next, A), 404).await["error"], "book-import-missing");
        }
    }

    #[tokio::test]
    async fn replacing_a_processing_preview_cancels_before_disconnect_and_leaves_only_the_replacement() {
        if !crate::mcp::isolated_test("speech::api::books::tests::replacing_a_processing_preview_cancels_before_disconnect_and_leaves_only_the_replacement") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let old = Uuid::new_v4();
        let (release, client) = paused(&api, window(post(PREVIEW, FILE), A, Some(old)), "parse").await;
        assert_eq!(send(&api, cancel(old, A), 200).await["cancelled"], true);
        client.abort();
        assert!(client.await.unwrap_err().is_cancelled());
        let new = window(post(PREVIEW, FILE.replace("First page.", "Second page.")), A, Some(Uuid::new_v4()));
        let replacement = send(&api, new, 200).await;
        let before = tree(&st.workspace);
        release.send(()).unwrap();
        wait_for_release(&st, old).await;
        assert_eq!(tree(&st.workspace), before);
        assert_eq!(fs::read_dir(st.workspace.join(".imports")).unwrap().count(), 1);
        assert!(import_dir(&st, replacement["id"].as_str().unwrap()).join("book.json").is_file());

        let abandoned = Uuid::new_v4();
        let (release, client) = paused(&api, window(post(PREVIEW, FILE), A, Some(abandoned)), "parse").await;
        client.abort();
        assert!(client.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        wait_for_release(&st, abandoned).await;
        assert_eq!(tree(&st.workspace), before);
        assert_eq!(send(&api, cancel(abandoned, A), 404).await["error"], "book-import-missing");
    }

    #[tokio::test]
    async fn registration_precedes_body_and_commit_races_cancel() {
        if !crate::mcp::isolated_test("speech::api::books::tests::registration_precedes_body_and_commit_races_cancel") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let initial = tree(&st.workspace);
        for path in [PREVIEW, IMPORT] {
            let (entered, receiving) = tokio::sync::oneshot::channel();
            let stream = futures_util::stream::once(async move {
                entered.send(()).unwrap();
                std::future::pending::<Result<String, std::io::Error>>().await
            });
            let id = Uuid::new_v4();
            let request = window(post(path, Body::from_stream(stream)), A, Some(id));
            let reading = tokio::spawn(api.clone().oneshot(request));
            receiving.await.unwrap();
            reject_spoofs(&api, path, id).await;
            assert_eq!(send(&api, cancel(id, A), 200).await, json!({"cancelled":true}));
            assert_eq!(json_response(reading.await.unwrap().unwrap(), 409).await["error"], CANCELLED);
            assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
            assert_eq!(tree(&st.workspace), initial);
        }

        let id = Uuid::new_v4();
        let (release, upload) = paused(&api, window(post(PREVIEW, FILE), A, Some(id)), "parse").await;
        release.send(()).unwrap();
        let attempt = api.clone().oneshot(cancel(id, A)).await.unwrap();
        let response = upload.await.unwrap();
        match attempt.status() {
            StatusCode::OK => {
                assert_eq!(json_response(attempt, 200).await, json!({"cancelled":true}));
                assert_eq!(json_response(response, 409).await["error"], CANCELLED);
                assert_eq!(tree(&st.workspace), initial);
            }
            StatusCode::CONFLICT | StatusCode::NOT_FOUND => {
                let result = json_response(response, 200).await;
                assert!(import_dir(&st, result["id"].as_str().unwrap()).join("book.json").is_file());
            }
            other => panic!("{other}"),
        }
        assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
    }

    fn window_put(pid: &str, base: u64, project: &sp::SpeechProject) -> Request {
        let request = axum::http::Request::put(format!("/projects/{pid}"))
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-project-rev", base.to_string())
            .body(Body::from(serde_json::to_vec(project).unwrap())).unwrap();
        window(request, A, None)
    }

    async fn queued_put(api: &Router, mut request: Request) -> tokio::task::JoinHandle<Response> {
        let waiting = Arc::new(tokio::sync::Notify::new());
        request.extensions_mut().insert(waiting.clone());
        let api = api.clone();
        let mut client = tokio::spawn(async move { api.oneshot(request).await.unwrap() });
        tokio::select! {
            _ = waiting.notified() => client,
            response = &mut client => panic!("PUT did not wait for the rebuild: {response:?}"),
        }
    }

    #[tokio::test]
    async fn an_unpublished_rebuild_does_not_reject_a_waiting_save() {
        if !crate::mcp::isolated_test("speech::api::books::tests::an_unpublished_rebuild_does_not_reject_a_waiting_save") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "manuscript";
        voiced(&st, pid);
        let dir = st.workspace.join(pid);
        let cache = cached(&api).await;
        for cancel_request in [true, false] {
            let base = crate::app::project_revision_at(&dir).unwrap();
            let mut draft = crate::speech::load(&st.workspace, pid).unwrap();
            draft.name = format!("Edited at {base}");
            let id = Uuid::new_v4();
            let data = json!({"into":pid, "id":cache, "chapters":[{"index":0,"title":"Unpublished"}], "summary_only":true});
            let (release, applying) = paused(&api, window(post(IMPORT, data.to_string()), A, Some(id)), "rebuild").await;
            let saving = queued_put(&api, window_put(pid, base, &draft)).await;
            if cancel_request {
                assert_eq!(send(&api, cancel(id, A), 200).await["cancelled"], true);
            } else {
                fs::write(dir.join("backups"), b"not a directory").unwrap();
            }
            release.send(()).unwrap();
            let response = applying.await.unwrap();
            if cancel_request {
                assert_eq!(json_response(response, 409).await["error"], CANCELLED);
            } else {
                assert_eq!(json_response(response, 400).await["error"], "book-refused");
            }
            json_response(saving.await.unwrap(), 200).await;
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), base + 1);
            let saved = crate::speech::load(&st.workspace, pid).unwrap();
            assert_eq!(saved.name, draft.name);
            assert_eq!(saved.chapters[0].title, draft.chapters[0].title);
            assert_eq!(saved.chapters[0].blocks[0].active, Some(1));
            assert_eq!(saved.dictionary[0].say, "Original");
            assert_eq!(fs::read(dir.join("takes/one.wav")).unwrap(), b"RIFF");
        }
    }

    #[tokio::test]
    async fn disconnected_put_finishes_before_rebuild_reads_the_project() {
        if !crate::mcp::isolated_test("speech::api::books::tests::disconnected_put_finishes_before_rebuild_reads_the_project") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "manuscript";
        voiced(&st, pid);
        let dir = st.workspace.join(pid);
        let base = crate::app::project_revision_at(&dir).unwrap();
        let cache = cached(&api).await;
        let mut draft = crate::speech::load(&st.workspace, pid).unwrap();
        draft.name = "Manual".into();
        draft.dictionary[0].say = "Edited".into();
        let mut notices = crate::app::subscribe_project_events();
        let mut request = window_put(pid, base, &draft);
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        request.extensions_mut().insert(gate.clone());
        let mut client = tokio::spawn(api.clone().oneshot(request));
        tokio::select! {
            _ = gate.wait() => (),
            response = &mut client => panic!("PUT did not reach its writer: {response:?}"),
        }
        client.abort();
        assert!(client.await.unwrap_err().is_cancelled());
        assert!(st.book_operations.rebuild_boundary(pid).try_write().is_err());

        let body = json!({"into":pid, "id":cache, "chapters":[{"index":0,"title":"Updated"}],
            "names":["Ada", "New"], "summary_only":true});
        let request = window(post(IMPORT, body.to_string()), A, Some(Uuid::new_v4()));
        let (release, applying) = paused(&api, request, "writer").await;
        release.send(()).unwrap();
        gate.wait().await;
        let result = json_response(applying.await.unwrap(), 200).await;
        assert_eq!(result["stats"]["kept"], 1);
        for rev in [base + 1, base + 2] {
            let notice: Value = serde_json::from_str(&notices.try_recv().unwrap()).unwrap();
            assert_eq!(notice["by"], format!("window:{A}"));
            assert_eq!(notice["rev"], rev);
        }
        let saved = crate::speech::load(&st.workspace, pid).unwrap();
        assert_eq!(saved.name, "Manual");
        assert_eq!(saved.chapters.len(), 1);
        assert_eq!(saved.chapters[0].title, "Updated");
        let block = &saved.chapters[0].blocks[0];
        assert_eq!(block.id, draft.chapters[0].blocks[0].id);
        assert_eq!(block.active, Some(1));
        assert_eq!(block.takes[0].file, "one.wav");
        assert_eq!(fs::read(dir.join("takes/one.wav")).unwrap(), b"RIFF");
        assert_eq!(saved.dictionary.len(), 2);
        assert_eq!(saved.dictionary[0].say, "Edited");
        assert_eq!(saved.dictionary[1].find, "New");
    }

    #[tokio::test]
    async fn same_window_undo_cannot_cross_a_rebuild_even_without_its_http_response() {
        if !crate::mcp::isolated_test("speech::api::books::tests::same_window_undo_cannot_cross_a_rebuild_even_without_its_http_response") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "manuscript";
        voiced(&st, pid);
        let dir = st.workspace.join(pid);
        let old = crate::speech::load(&st.workspace, pid).unwrap();
        let put = |base, project: &sp::SpeechProject| window_put(pid, base, project);
        let base = crate::app::project_revision_at(&dir).unwrap();
        let cache = cached(&api).await;
        let body = json!({"into":pid, "id":cache, "chapters":[{"index":0,"title":"Updated"}], "summary_only":true});
        let id = Uuid::new_v4();
        let (release, applying) = paused(&api, window(post(IMPORT, body.to_string()), A, Some(id)), "commit").await;
        let undo = queued_put(&api, put(base, &old)).await;
        let mut notices = crate::app::subscribe_project_events();
        applying.abort();
        assert!(applying.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        assert_eq!(json_response(undo.await.unwrap(), 409).await["error"], PROJECT_CHANGED);
        let boundary = st.book_operations.rebuild_boundary(pid);
        assert_eq!(*boundary.read().await, base + 1);
        let notice: Value = serde_json::from_str(&notices.try_recv().unwrap()).unwrap();
        assert_eq!(notice["by"], format!("window:{A}"));
        assert_eq!(notice["rev"], base + 1);
        assert_eq!(send(&api, put(base, &old), 409).await["error"], PROJECT_CHANGED);
        let fresh = crate::speech::load(&st.workspace, pid).unwrap();
        assert_eq!(fresh.chapters[0].title, "Updated");
        assert_eq!(fresh.chapters[0].blocks[0].active, Some(1));
        assert_eq!(fs::read(dir.join("takes/one.wav")).unwrap(), b"RIFF");
        // Ordinary same-window undo still crosses saves made after the replacement.
        let response = api.clone().oneshot(put(base + 1, &fresh)).await.unwrap();
        assert_eq!(response.headers()["x-project-rev"].to_str().unwrap(), (base + 2).to_string());
        json_response(response, 200).await;
        send(&api, put(base + 1, &fresh), 200).await;
        assert_eq!(crate::app::project_revision_at(&dir).unwrap(), base + 3);
    }

    #[tokio::test]
    async fn counts_use_one_read_only_snapshot_including_pending_recovery() {
        if !crate::mcp::isolated_test("speech::api::books::tests::counts_use_one_read_only_snapshot_including_pending_recovery") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "pending";
        voiced(&st, pid);
        let dir = st.workspace.join(pid);
        let cache = cached(&api).await;
        let base = crate::app::project_revision_at(&dir).unwrap();
        let count = |rev: u64| post(&format!("{IMPORT}?rev={rev}"), json!({
            "id":cache,"into":pid,"chapters":[{"index":0}],"dry_run":true
        }).to_string());

        // A crash left the old document in the backup and the old dictionary live.
        let document = dir.join("project.json");
        let backup = dir.join("project.json.bak");
        fs::rename(&document, &backup).unwrap();
        fs::write(&document, b"{}").unwrap();
        let digest = |path: &Path| *blake3::hash(&fs::read(path).unwrap()).as_bytes();
        let new_dictionary = *blake3::hash(b"[]").as_bytes();
        let payload = serde_json::to_vec(&json!({
            "old_project":digest(&backup), "old_dictionary":digest(&dir.join("dictionary.json")),
            "new_project":digest(&document), "new_dictionary":new_dictionary
        })).unwrap();
        let mut record = blake3::hash(&payload).as_bytes().to_vec();
        record.extend(payload);
        fs::write(dir.join("save.pending"), record).unwrap();
        let before = tree(&st.workspace);
        assert_eq!(send(&api, count(base), 200).await["stats"]["kept"], 1);
        assert_eq!(tree(&st.workspace), before);

        // A revision writer outside Speech can still advance the revision during the read.
        let (release, pending) = paused(&api, count(base + 1), "snapshot").await;
        crate::app::save_with_revision(&dir, || Ok(())).unwrap();
        release.send(()).unwrap();
        assert_eq!(json_response(pending.await.unwrap(), 409).await["error"], PROJECT_CHANGED);
        assert_eq!(fs::read(document).unwrap(), b"{}");
        assert!(backup.is_file() && dir.join("save.pending").is_file());
    }

    #[tokio::test]
    async fn editor_apply_keeps_the_counted_revision_across_detachment_and_recount() {
        if !crate::mcp::isolated_test("speech::api::books::tests::editor_apply_keeps_the_counted_revision_across_detachment_and_recount") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "story";
        voiced(&st, pid);
        let dir = st.workspace.join(pid);
        let request = |cache: &str, title: &str, dry: bool, id| window(post(IMPORT, json!({
            "id": cache, "into": pid, "chapters": [{"index": 0, "title": title}],
            "dry_run": dry, "summary_only": true
        }).to_string()), A, Some(id));
        for (restart, detached, body_revision) in [
            (false, false, false), (false, true, false), (true, false, false), (true, true, false),
            (false, false, true), (false, true, true), (true, false, true), (true, true, true),
        ] {
            let cache = cached(&api).await;
            let base = crate::app::project_revision_at(&dir).unwrap();
            let confirmed = |title: &str, dry: bool, id, rev: u64| {
                if body_revision {
                    window(post(IMPORT, json!({
                        "id": cache, "into": pid, "chapters": [{"index": 0, "title": title}],
                        "dry_run": dry, "summary_only": true, "rev": rev
                    }).to_string()), A, Some(id))
                } else {
                    let mut req = request(&cache, title, dry, id);
                    req.headers_mut().insert("x-project-rev", rev.to_string().parse().unwrap());
                    req
                }
            };
            send(&api, confirmed("Older", true, Uuid::new_v4(), base), 200).await;
            let st = if restart { AppState::new(root.path()) } else { st.clone() };
            let api = crate::app::build_router(st.clone());
            let id = Uuid::new_v4();
            let apply = confirmed("Older", false, id, base);
            let (release, pending) = paused(&api, apply, "writer").await;
            if detached {
                pending.abort();
                let newer = cached(&api).await;
                send(&api, request(&newer, "Newer", true, Uuid::new_v4()), 200).await;
                send(&api, request(&newer, "Newer", false, Uuid::new_v4()), 200).await;
            } else {
                let mut draft = crate::speech::load(&st.workspace, pid).unwrap();
                draft.chapters[0].title = "Newer".into();
                draft.chapters[0].blocks[0].note = "Keep".into();
                send(&api, window_put(pid, base, &draft), 200).await;
            }
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), base + 1);
            let before = tree(&st.workspace);
            send(&api, request(&cache, "Recount", true, Uuid::new_v4()), 200).await;
            release.send(()).unwrap();
            if detached {
                assert!(pending.await.unwrap_err().is_cancelled());
                wait_for_release(&st, id).await;
            } else {
                assert_eq!(json_response(pending.await.unwrap(), 409).await["error"], PROJECT_CHANGED);
            }
            assert_eq!(tree(&st.workspace), before);
            let saved = crate::speech::load(&st.workspace, pid).unwrap();
            assert_eq!(saved.chapters[0].title, "Newer");
            assert_eq!(saved.chapters[0].blocks[0].note, "Keep");
            assert_eq!(saved.chapters[0].blocks[0].active, Some(1));
            assert_eq!(saved.dictionary[0].say, "Original");
            assert_eq!(fs::read(dir.join("takes/one.wav")).unwrap(), b"RIFF");
            send(&api, confirmed("Recount", false, Uuid::new_v4(), base + 1), 200).await;
        }
    }

    #[tokio::test]
    async fn private_counts_never_bind_a_later_unconditional_apply() {
        if !crate::mcp::isolated_test("speech::api::books::tests::private_counts_never_bind_a_later_unconditional_apply") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "latest";
        voiced(&st, pid);
        let dir = st.workspace.join(pid);
        let request = |cache: &str, dry: bool, id| window(post(IMPORT, json!({
            "id": cache, "into": pid, "chapters": [{"index": 0, "title": "Updated"}],
            "dry_run": dry, "summary_only": true
        }).to_string()), A, Some(id));
        for restart in [false, true] {
            let cache = cached(&api).await;
            let before = tree(&st.workspace);
            let id = Uuid::new_v4();
            for _ in 0..3 {
                send(&api, request(&cache, true, id), 200).await;
                assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
                assert_eq!(tree(&st.workspace), before);
            }
            let st = if restart { AppState::new(root.path()) } else { st.clone() };
            let api = crate::app::build_router(st.clone());
            let base = crate::app::project_revision_at(&dir).unwrap();
            let mut draft = crate::speech::load(&st.workspace, pid).unwrap();
            draft.chapters[0].blocks[0].note = format!("Edited at {base}");
            send(&api, window_put(pid, base, &draft), 200).await;
            let answer = send(&api, request(&cache, false, id), 200).await;
            let old: sp::SpeechProject = serde_json::from_slice(&fs::read(answer["backup"].as_str().unwrap()).unwrap()).unwrap();
            let saved = crate::speech::load(&st.workspace, pid).unwrap();
            for snapshot in [old, saved] {
                let block = &snapshot.chapters[0].blocks[0];
                assert_eq!(block.note, draft.chapters[0].blocks[0].note);
                assert_eq!(block.active, Some(1));
                assert_eq!(snapshot.dictionary[0].say, "Original");
            }
            assert_eq!(fs::read(dir.join("takes/one.wav")).unwrap(), b"RIFF");
        }
    }

    #[tokio::test]
    async fn project_and_revision_refusals_are_localized_without_mutating_the_snapshot() {
        if !crate::mcp::isolated_test("speech::api::books::tests::project_and_revision_refusals_are_localized_without_mutating_the_snapshot") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "story";
        voiced(&st, pid);
        let cache = cached(&api).await;
        let before = tree(&st.workspace);
        let mut translations = std::collections::HashSet::new();
        let id = Uuid::new_v4();
        for lang in crate::i18n::LANGUAGES {
            crate::i18n::set_language(lang).unwrap();
            for (target, path, status, code) in [
                ("bad/pid", IMPORT, 400, "bad_request"),
                (pid, "/projects/from-book?rev=-1", 400, "invalid_revision"),
                (pid, "/projects/from-book?rev=0", 409, PROJECT_CHANGED),
            ] {
                let body = json!({"id": cache, "into": target, "chapters": [{"index": 0}]});
                let refusal = send(&api, window(post(path, body.to_string()), A, Some(id)), status).await;
                assert_eq!(refusal["error"], code);
                let detail = refusal["detail"].as_str().unwrap();
                assert!(translations.insert(detail.to_owned()), "{lang} {code}: {detail}");
                assert!(!detail.contains("bad/pid") && !detail.contains(&cache));
                if code == "invalid_revision" {
                    for fields in [r#""rev":1,"rev":1"#, r#""rev":null,"r\u0065v":2"#] {
                        let raw = format!(r#"{{"id":"{cache}","into":"{pid}","chapters":[{{"index":0}}],{fields}}}"#);
                        let duplicate = send(&api, window(post(IMPORT, raw), A, Some(id)), 400).await;
                        assert_eq!(duplicate["error"], code);
                        assert_eq!(duplicate["detail"], detail);
                    }
                }
                assert_eq!(tree(&st.workspace), before);
            }
        }
        // A writer outside the Speech lock can still win after validation.
        let dir = st.workspace.join(pid);
        let base = crate::app::project_revision_at(&dir).unwrap();
        let body = json!({"id":cache, "into":pid, "chapters":[{"index":0}]});
        let request = window(post(&format!("{IMPORT}?rev={base}"), body.to_string()), A, Some(id));
        let (release, pending) = paused(&api, request, "commit").await;
        crate::app::save_with_revision(&dir, || Ok(())).unwrap();
        release.send(()).unwrap();
        let refused = json_response(pending.await.unwrap(), 409).await;
        assert_eq!(refused["error"], PROJECT_CHANGED);
        let expected = json_response(BookWindow::project_changed(), 409).await;
        assert_eq!(refused["detail"], expected["detail"]);
        assert!(!dir.join("backups").exists());
    }

    #[tokio::test]
    async fn selection_revisions_failure_and_retry_keep_the_voiced_snapshot() {
        if !crate::mcp::isolated_test("speech::api::books::tests::selection_revisions_failure_and_retry_keep_the_voiced_snapshot") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let pid = "story";
        voiced(&st, pid);
        let dir = st.workspace.join(pid);
        let cache = cached(&api).await;
        let src = import_dir(&st, &cache);
        let before = tree(&st.workspace);
        for into in [None, Some(pid)] {
            for chapters in [json!([]), json!([{"index":0},{"index":0}]), json!([{"index":0},{"index":1}])] {
                let request = post(IMPORT, json!({"id":cache,"into":into,"chapters":chapters}).to_string());
                assert_eq!(send(&api, request, 400).await["error"], "book-invalid-selection");
                assert_eq!(tree(&st.workspace), before);
            }
        }
        let data = json!({"id":cache,"into":pid,"chapters":[{"index":0}],"names":["Ada","New"],"summary_only":true});
        let duplicate_id = format!(r#"{{"id":"{cache}","id":"{cache}","into":"{pid}","chapters":[{{"index":0}}]}}"#);
        let rejected = api.clone().oneshot(post(IMPORT, duplicate_id)).await.unwrap();
        assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(tree(&st.workspace), before);
        let base = crate::app::project_revision_at(&dir).unwrap();
        let mut count = data.clone();
        count["dry_run"] = json!(true);
        let mut request = post(&format!("{IMPORT}?rev={base}"), count.to_string());
        let no_shown: Probe = Arc::new(|phase| assert_ne!(phase, "shown"));
        request.extensions_mut().insert(no_shown);
        let dry = send(&api, request, 200).await;
        assert_eq!(dry["stats"]["kept"], 1);
        assert_eq!(dry["project_id"], pid);
        assert!(dry.get("project").is_none() && dry.get("backup").is_none());
        for rev in [0, base + 1] {
            let request = post(&format!("{IMPORT}?rev={rev}"), count.to_string());
            assert_eq!(send(&api, request, 409).await["error"], PROJECT_CHANGED);
        }
        assert_eq!(tree(&st.workspace), before);
        for query in ["rev=0&rev=0", "%72ev=-1", "rev=9007199254740992", "rev="] {
            let request = post(&format!("{IMPORT}?{query}"), data.to_string());
            assert_eq!(send(&api, request, 400).await["error"], "invalid_revision");
        }
        let mut conditional = data.clone();
        for invalid in json!([null, "1", -1, 1.5, 9007199254740992u64]).as_array().unwrap() {
            conditional["rev"] = invalid.clone();
            assert_eq!(send(&api, post(IMPORT, conditional.to_string()), 400).await["error"], "invalid_revision");
        }
        conditional["rev"] = json!(base);
        let duplicate = post(&format!("{IMPORT}?rev={base}"), conditional.to_string());
        assert_eq!(send(&api, duplicate, 400).await["error"], "invalid_revision");
        let mut both = post(&format!("{IMPORT}?rev={base}"), data.to_string());
        both.headers_mut().insert("x-project-rev", base.to_string().parse().unwrap());
        assert_eq!(send(&api, both, 400).await["error"], "invalid_revision");
        let mut stale = post(IMPORT, data.to_string());
        stale.headers_mut().insert("x-project-rev", "0".parse().unwrap());
        assert_eq!(send(&api, stale, 409).await["error"], PROJECT_CHANGED);
        assert_eq!(tree(&st.workspace), before);

        let fail = dir.join("project.json.tmp");
        fs::create_dir(&fail).unwrap();
        let id = Uuid::new_v4();
        let backups = dir.join("backups");
        let earlier = backups.join("project-earlier.json");
        for existing in [false, true] {
            if existing {
                fs::create_dir(&backups).unwrap();
                fs::write(&earlier, b"earlier snapshot").unwrap();
            }
            let blocked = tree(&st.workspace);
            for _ in 0..2 {
                let failed = window(post(IMPORT, data.to_string()), A, Some(id));
                assert_eq!(send(&api, failed, 400).await["error"], "book-refused");
                assert_eq!(send(&api, cancel(id, A), 404).await["error"], "book-import-missing");
                assert_eq!(tree(&st.workspace), blocked);
            }
        }
        fs::remove_dir(fail).unwrap();
        assert_eq!(crate::app::project_revision_at(&dir).unwrap(), base);
        for file in ["project.json", "dictionary.json", "takes/one.wav"] {
            assert_eq!(fs::read(dir.join(file)).unwrap(), before[&dir.join(file)]);
        }
        assert_eq!(fs::read(src.join("book.json")).unwrap(), before[&src.join("book.json")]);

        let request = window(post(IMPORT, data.to_string()), A, Some(id));
        let (release, applying) = paused(&api, request, "writer").await;
        crate::speech::storage::try_edit(&st.workspace, pid, |old| {
            old.name = "Manual".into();
            old.chapters[0].blocks[0].note = "Approved by reader".into();
            old.dictionary[0].say = "Edited".into();
            Ok(())
        }).unwrap();
        let mut notices = crate::app::subscribe_project_events();
        release.send(()).unwrap();
        let result = json_response(applying.await.unwrap(), 200).await;
        assert_eq!(result["project_id"], pid);
        assert_eq!(result["stats"], dry["stats"]);
        assert!(result.get("project").is_none());
        let notice: Value = serde_json::from_str(&notices.try_recv().unwrap()).unwrap();
        assert_eq!(notice["by"], format!("window:{A}"));
        assert_eq!(notice["pid"], pid);
        assert_eq!(notice["rev"], base + 2);
        assert!(!notice.to_string().contains(&id.to_string()));
        assert!(notices.is_empty());
        let backup = result["backup"].as_str().unwrap();
        assert_eq!(fs::read(&earlier).unwrap(), b"earlier snapshot");
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 2);
        let old: sp::SpeechProject = serde_json::from_slice(&fs::read(backup).unwrap()).unwrap();
        assert_eq!(old.name, "Manual");
        assert_eq!(old.dictionary.len(), 1);
        assert_eq!(old.dictionary[0].say, "Edited");
        let saved = crate::speech::load(&st.workspace, pid).unwrap();
        assert_eq!(saved.name, "Manual");
        assert_eq!(saved.dictionary.len(), 2);
        assert_eq!(saved.dictionary[0].say, "Edited");
        assert_eq!(saved.dictionary[1].find, "New");
        let block = &saved.chapters[0].blocks[0];
        assert_eq!(block.note, "Approved by reader");
        assert_eq!(block.id, old.chapters[0].blocks[0].id);
        assert_eq!(block.active, Some(1));
        assert_eq!(block.takes[0].file, "one.wav");
        assert_eq!(fs::read(dir.join("takes/one.wav")).unwrap(), b"RIFF");
        assert!(!src.exists());
        let mut full = data.clone();
        full["id"] = json!(cached(&api).await);
        full.as_object_mut().unwrap().remove("summary_only");
        let mut request = post(IMPORT, full.to_string());
        request.headers_mut().insert("x-project-rev", (base + 2).to_string().parse().unwrap());
        let full = send(&api, request, 200).await;
        assert_eq!(full["project"]["name"], "Manual");
        assert_eq!(full["stats"], dry["stats"]);
        assert_ne!(full["backup"], backup);
        assert!(Path::new(backup).is_file());
    }

    #[tokio::test]
    async fn creation_keeps_order_empty_overrides_and_does_not_shape_a_summary() {
        if !crate::mcp::isolated_test("speech::api::books::tests::creation_keeps_order_empty_overrides_and_does_not_shape_a_summary") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        for summary in [true, false] {
            let file = FILE.replace("First page.", "Chapter 1\nFirst.\nChapter 2\nSecond.");
            let preview = send(&api, post(PREVIEW, file), 200).await;
            let cache = preview["id"].as_str().unwrap();
            let src = import_dir(&st, cache);
            let data = json!({"id":cache,"summary_only":summary,"chapters":[
                {"index":1,"title":""},{"index":0,"title":"Last","text":""}
            ]});
            let cover = src.join("cover.jpg");
            fs::create_dir(&cover).unwrap();
            let before = tree(&st.workspace);
            assert_eq!(send(&api, post(IMPORT, data.to_string()), 400).await["error"], "book-refused");
            assert_eq!(tree(&st.workspace), before);
            fs::remove_dir(&cover).unwrap();
            fs::write(&cover, b"cover").unwrap();
            let mut request = post(IMPORT, data.to_string());
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let observed = calls.clone();
            let probe: Probe = Arc::new(move |phase| {
                if phase == "shown" { observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }
            });
            request.extensions_mut().insert(probe);
            let answer = send(&api, request, 200).await;
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), usize::from(!summary));
            assert_eq!(answer.get("project").is_none(), summary);
            let pid = answer["project_id"].as_str().unwrap();
            let saved = crate::speech::load(&st.workspace, pid).unwrap();
            assert_eq!(saved.chapters[0].title, "");
            assert_eq!(saved.chapters[0].blocks[0].text, "Second.");
            assert_eq!(saved.chapters[1].title, "Last");
            assert!(saved.chapters[1].blocks.is_empty());
            assert_eq!(fs::read(st.workspace.join(pid).join("cover.jpg")).unwrap(), b"cover");
            assert!(!src.exists());
        }
    }

    #[tokio::test]
    async fn from_book_uses_block_chars_for_creation_and_rebuild_and_keeps_the_preview_on_error() {
        if !crate::mcp::isolated_test("speech::api::books::tests::from_book_uses_block_chars_for_creation_and_rebuild_and_keeps_the_preview_on_error") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());

        let preview = send(&api, post(PREVIEW, FILE.replace("First page.", "Chapter 1\nFirst.\nChapter 2\nSecond.")), 200).await;
        let cache = preview["id"].as_str().unwrap().to_owned();
        let long = "Короткое первое предложение. ".repeat(18);
        let before = tree(&st.workspace);
        let bad = window(post(IMPORT, json!({
            "id": cache, "chapters": [{"index": 0, "text": long}, {"index": 1, "text": long}], "block_chars": 0
        }).to_string()), A, Some(Uuid::new_v4()));
        let error = send(&api, bad, 400).await;
        assert_eq!(error["error"], "speech-block-chars-invalid");
        assert_eq!(tree(&st.workspace), before);
        assert!(import_dir(&st, &cache).join("book.json").is_file());

        let mut request = window(post(IMPORT, json!({
            "id": cache,
            "chapters": [{"index": 0, "title": "One", "text": long}, {"index": 1, "title": "Two", "text": long}],
            "block_chars": 100,
            "summary_only": true
        }).to_string()), A, Some(Uuid::new_v4()));
        let no_shown: Probe = Arc::new(|phase| assert_ne!(phase, "shown"));
        request.extensions_mut().insert(no_shown);
        let created = send(&api, request, 200).await;
        assert!(created.get("project").is_none());
        let pid = created["project_id"].as_str().unwrap();
        let saved = crate::speech::load(&st.workspace, pid).unwrap();
        assert_eq!(saved.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
        let texts: Vec<_> = saved.blocks().map(|block| block.text.as_str()).collect();
        assert!(texts.len() > 4 && texts.iter().all(|text| text.chars().count() <= 100));
        let mut summary = sp::BlockCharsSummary::new(100);
        for text in texts {
            summary.include(text);
        }
        assert_eq!(created["block_chars"], json!(summary));
        assert!(!import_dir(&st, &cache).exists());

        voiced(&st, "story");
        let old_id = crate::speech::load(&st.workspace, "story").unwrap().chapters[0].blocks[0].id.clone();
        let cache = cached(&api).await;
        let fresh = "Первый второй третий четвёртый пятый шестой.";
        let body = json!({
            "id": cache, "into": "story", "chapters": [{"index": 0, "text": format!("First page.\n\n{fresh}")}],
            "block_chars": 20, "summary_only": true
        });
        let before = tree(&st.workspace);
        let mut invalid_body = body.clone();
        invalid_body["dry_run"] = json!(true);
        invalid_body["block_chars"] = json!(0);
        let invalid = window(post(IMPORT, invalid_body.to_string()), A, Some(Uuid::new_v4()));
        assert_eq!(send(&api, invalid, 400).await["error"], "speech-block-chars-invalid");
        assert_eq!(tree(&st.workspace), before);
        assert!(import_dir(&st, &cache).join("book.json").is_file());

        let mut dry_body = body.clone();
        dry_body["dry_run"] = json!(true);
        let mut dry_request = window(post(IMPORT, dry_body.to_string()), A, Some(Uuid::new_v4()));
        let no_shown: Probe = Arc::new(|phase| assert_ne!(phase, "shown"));
        dry_request.extensions_mut().insert(no_shown);
        let dry = send(&api, dry_request, 200).await;
        assert_eq!(dry["stats"].as_object().unwrap().len(), 4);
        assert_eq!(dry["stats"]["kept"], 1);
        assert!(dry["stats"]["added"].as_u64().unwrap() > 1);
        assert_eq!(dry["stats"]["dropped"], 0);
        assert_eq!(dry["stats"]["dropped_voiced"], 0);
        assert_eq!(dry["block_chars"]["limit"], 20);
        assert_eq!(dry["block_chars"]["over"], 0);
        assert!(dry["block_chars"]["max"].as_u64().unwrap() <= 20);
        assert_eq!(tree(&st.workspace), before);

        let mut apply_request = window(post(IMPORT, body.to_string()), A, Some(Uuid::new_v4()));
        let no_shown: Probe = Arc::new(|phase| assert_ne!(phase, "shown"));
        apply_request.extensions_mut().insert(no_shown);
        let applied = send(&api, apply_request, 200).await;
        assert!(applied.get("project").is_none());
        assert_eq!(applied["stats"], dry["stats"]);
        assert_eq!(applied["block_chars"], dry["block_chars"]);
        assert!(!import_dir(&st, &cache).exists());
        let saved = crate::speech::load(&st.workspace, "story").unwrap();
        let blocks = &saved.chapters[0].blocks;
        assert_eq!(blocks[0].id, old_id);
        assert_eq!((blocks[0].text.as_str(), blocks[0].active), ("First page.", Some(1)));
        let made = &blocks[1..];
        assert_eq!(made.len(), dry["stats"]["added"].as_u64().unwrap() as usize);
        assert!(made.iter().all(|block| block.text.chars().count() <= 20));
        assert_eq!(made.iter().map(|block| block.text.as_str()).collect::<Vec<_>>().join(" "), fresh);
        assert_eq!(applied["block_chars"], json!(sp::block_chars_summary(made.iter(), 20)));
    }

    #[tokio::test]
    async fn reordered_book_chapters_keep_identical_voiced_paragraphs_and_limit_counts_only_new_blocks() {
        if !crate::mcp::isolated_test("speech::api::books::tests::reordered_book_chapters_keep_identical_voiced_paragraphs_and_limit_counts_only_new_blocks") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        let mut old = sp::SpeechProject::default();
        for (id, title, file) in [("a", "А", "a.wav"), ("b", "Б", "b.wav")] {
            let mut block = sp::Block {
                id: format!("block-{id}"), speaker: "Р".into(), text: "Одинаковый абзац.".into(), ..Default::default()
            };
            block.takes.push(sp::Take { n: 1, file: file.into(), ..Default::default() });
            block.active = Some(1);
            old.chapters.push(sp::Chapter { id: id.into(), title: title.into(), blocks: vec![block] });
        }
        crate::speech::save(&st.workspace, "story", &old).unwrap();
        let preview = send(&api, post(PREVIEW, FILE.replace("First page.", "Chapter 1\nFirst.\nChapter 2\nSecond.")), 200).await;
        let cache = preview["id"].as_str().unwrap().to_owned();
        let request = window(post(IMPORT, json!({
            "id": cache, "into": "story", "summary_only": true, "block_chars": 3,
            "chapters": [
                {"index": 1, "title": "Б", "text": "Одинаковый абзац."},
                {"index": 0, "title": "А", "text": "Одинаковый абзац."}
            ]
        }).to_string()), A, Some(Uuid::new_v4()));
        let answer = send(&api, request, 200).await;
        assert_eq!(answer["stats"], json!({"kept": 2, "added": 0, "dropped": 0, "dropped_voiced": 0}));
        assert_eq!(answer["block_chars"], json!({"limit": 3, "max": 0, "over": 0}));
        let saved = crate::speech::load(&st.workspace, "story").unwrap();
        assert_eq!(saved.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Б", "А"]);
        assert_eq!(saved.chapters[0].blocks[0].id, "block-b");
        assert_eq!(saved.chapters[1].blocks[0].id, "block-a");
        assert_eq!(saved.chapters[0].blocks[0].takes[0].file, "b.wav");
        assert_eq!(saved.chapters[1].blocks[0].takes[0].file, "a.wav");
        assert_eq!((saved.chapters[0].blocks[0].active, saved.chapters[1].blocks[0].active), (Some(1), Some(1)));
    }

    #[tokio::test]
    async fn preview_chapters_expose_safe_removals_from_epub_fb2_and_cp1251() {
        if !crate::mcp::isolated_test("speech::api::books::tests::preview_chapters_expose_safe_removals_from_epub_fb2_and_cp1251") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());

        let xhtml = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <p id="one">😀 H2O, F1, 120 м²<a epub:type="noteref" href="#n">[1]</a> (https://example.com/a).</p>
            <p id="two">Глава 1. Перевод<a epub:type="noteref" href="#t">2</a>.</p>
            <aside id="n" epub:type="footnote"><p>[1] Полезный перевод.</p></aside>
            <aside id="t" epub:type="footnote"><p>[2] Второе примечание.</p></aside>
        </body></html>"##;
        let epub = epub_fixture(xhtml);
        let preview = send(&api, upload("notes.epub", &epub), 200).await;
        let cache = preview["id"].as_str().unwrap();
        assert_eq!(preview["removed"], json!({"notes": 2, "links": 1}));
        assert_eq!(preview["chapters"][0]["title"], "Первая");
        assert_eq!(preview["chapters"][1]["title"], "Вторая");

        let first = send(&api, get(&format!("/books/{cache}/chapters/0")), 200).await;
        let first_text = first["text"].as_str().unwrap();
        assert_eq!(first_text, "😀 H2O, F1, 120 м².");
        let first_removals = first["removals"].as_array().unwrap();
        assert_eq!(first_removals.len(), 2);
        assert_eq!(first_removals[0].as_object().unwrap().len(), 7);
        assert_eq!(first_removals[0]["kind"], "note");
        assert_eq!(first_removals[0]["text"], "[1] Полезный перевод.");
        assert_eq!(first_removals[1]["kind"], "link");
        assert_eq!(first_removals[1]["text"], " (https://example.com/a)");
        assert_eq!(first_removals[0]["offset"], first_removals[1]["offset"]);
        assert_eq!((&first_removals[0]["order"], &first_removals[1]["order"]), (&json!(0), &json!(1)));
        assert!(first_removals[0].get("chapter").is_none());
        let rendered = first.to_string();
        assert!(!rendered.contains(".imports") && !rendered.contains(&st.workspace.to_string_lossy().to_string()));

        let second = send(&api, get(&format!("/books/{cache}/chapters/1")), 200).await;
        assert_eq!(second["text"], "Глава 1. Перевод.");
        let second_removals = second["removals"].as_array().unwrap();
        assert_eq!(second_removals.len(), 1);
        assert_eq!(second_removals[0]["text"], "[2] Второе примечание.");
        assert_eq!(second_removals[0]["offset"], "Глава 1. Перевод".chars().count());
        assert!(!second.to_string().contains("Полезный перевод"));
        assert!(!first.to_string().contains("Второе примечание"));
        let restored = restore_chapter(&first);
        assert!(restored.contains("Полезный перевод."));
        assert!(restored.contains("https://example.com/a"));
        assert!(sp::blocks_of(&restored, "n", None)
            .iter()
            .any(|block| block.text.contains("Полезный перевод.")));
        let notes = first_removals.iter().chain(second_removals).filter(|r| r["kind"] == "note").count();
        let links = first_removals.iter().chain(second_removals).filter(|r| r["kind"] == "link").count();
        assert_eq!(preview["removed"], json!({"notes": notes, "links": links}));

        let fb2 = r##"<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><body><section>
            <title><p>Глава 1</p></title>
            <p>😀 F1, H2O и 120 м²<a type="note" l:href="#n">1</a>.</p>
        </section></body><body name="notes"><section id="n"><p>[1] Полезный перевод.</p></section></body></FictionBook>"##;
        let fb2_preview = send(&api, upload("notes.fb2", fb2.as_bytes()), 200).await;
        assert_eq!(fb2_preview["removed"], json!({"notes": 1, "links": 0}));
        let fb2_id = fb2_preview["id"].as_str().unwrap();
        let fb2_chapter = send(&api, get(&format!("/books/{fb2_id}/chapters/0")), 200).await;
        assert_eq!(fb2_chapter["title"], "Глава 1");
        assert_eq!(fb2_chapter["text"], "😀 F1, H2O и 120 м².");
        assert_eq!(fb2_chapter["removals"][0]["text"], "[1] Полезный перевод.");

        let legacy = "Глава 1\nТекст [1] и ссылка (https://example.com).\nГлава 2\nКонец.";
        let (encoded, _, _) = encoding_rs::WINDOWS_1251.encode(legacy);
        let legacy_preview = send(&api, upload("legacy.txt", &encoded), 200).await;
        assert_eq!(legacy_preview["removed"], json!({"notes": 1, "links": 1}));
        let legacy_id = legacy_preview["id"].as_str().unwrap();
        let legacy_chapter = send(&api, get(&format!("/books/{legacy_id}/chapters/0")), 200).await;
        assert_eq!(legacy_chapter["title"], "Глава 1");
        assert_eq!(legacy_chapter["text"], "Текст и ссылка.");
        assert_eq!(legacy_chapter["removals"].as_array().unwrap().len(), 2);
        assert_eq!(legacy_chapter["removals"][0]["text"], " [1]");
        assert_eq!(legacy_chapter["removals"][1]["kind"], "link");

        let old = json!({
            "title":"Старая", "author":"Автор", "lang":"ru",
            "chapters":[{"title":"Глава","text":"Старый текст"}],
            "removed":{"notes":0,"links":0}
        });
        fs::write(import_dir(&st, legacy_id).join("book.json"), old.to_string()).unwrap();
        let old_chapter = send(&api, get(&format!("/books/{legacy_id}/chapters/0")), 200).await;
        assert_eq!(old_chapter["text"], "Старый текст");
        assert_eq!(old_chapter["removals"], json!([]));
    }

    #[tokio::test]
    async fn book_removals_stay_with_their_chapter_across_dry_run_and_reimport_subset() {
        if !crate::mcp::isolated_test("speech::api::books::tests::book_removals_stay_with_their_chapter_across_dry_run_and_reimport_subset") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let api = crate::app::build_router(st.clone());
        voiced(&st, "story");
        let text = "Глава 1\nПервый [1].\nГлава 2\nВторой (https://example.com/a).\nГлава 3\nТретий [3].";
        let preview = send(&api, upload("chapters.txt", text.as_bytes()), 200).await;
        let cache = preview["id"].as_str().unwrap();
        assert_eq!(preview["removed"], json!({"notes": 2, "links": 1}));

        let first = send(&api, get(&format!("/books/{cache}/chapters/0")), 200).await;
        let second = send(&api, get(&format!("/books/{cache}/chapters/1")), 200).await;
        let third = send(&api, get(&format!("/books/{cache}/chapters/2")), 200).await;
        assert_eq!(first["removals"][0]["text"], "[1]");
        assert_eq!(second["removals"][0]["kind"], "link");
        assert_eq!(second["removals"][0]["text"], " (https://example.com/a)");
        assert_eq!(second["removals"][0]["offset"], "Второй".chars().count());
        assert_eq!(third["removals"][0]["text"], "[3]");
        assert!(!first.to_string().contains("https://example.com/a"));
        assert!(!second.to_string().contains("[3]"));
        assert!(!third.to_string().contains("[1]"));

        let restored = restore_chapter(&second);
        assert_eq!(restored, "Второй (https://example.com/a).");
        let before = tree(&st.workspace);
        let count = post(
            IMPORT,
            json!({
                "id":cache, "into":"story", "dry_run":true, "summary_only":true,
                "chapters":[{"index":1, "text":restored}]
            }).to_string(),
        );
        let counted = send(&api, count, 200).await;
        assert!(counted["stats"]["added"].as_u64().unwrap() >= 1);
        assert!(counted.get("project").is_none() && counted.get("backup").is_none());
        assert_eq!(tree(&st.workspace), before);
        assert_eq!(crate::speech::load(&st.workspace, "story").unwrap().chapters[0].blocks[0].text, "First page.");
        let still_first = send(&api, get(&format!("/books/{cache}/chapters/0")), 200).await;
        let still_second = send(&api, get(&format!("/books/{cache}/chapters/1")), 200).await;
        assert_eq!(still_first["removals"].as_array().unwrap().len(), 1);
        assert_eq!(still_second["removals"].as_array().unwrap().len(), 1);

        let source = import_dir(&st, cache);
        assert_eq!(source, st.workspace.join(".imports").join(cache));
        let created = send(
            &api,
            post(
                IMPORT,
                json!({"id":cache, "chapters":[{"index":1, "text":restored}]}).to_string(),
            ),
            200,
        ).await;
        let pid = created["project_id"].as_str().unwrap();
        let saved = crate::speech::load(&st.workspace, pid).unwrap();
        assert_eq!(saved.chapters.len(), 1);
        assert_eq!(saved.chapters[0].title, "Глава 2");
        let spoken: Vec<&str> = saved.chapters[0].blocks.iter().map(|block| block.text.as_str()).collect();
        assert!(spoken.iter().any(|line| line.contains("https://example.com/a")));
        assert!(spoken.iter().all(|line| !line.contains("Первый") && !line.contains("Третий")));
        assert!(!source.exists());
    }
}
