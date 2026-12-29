use super::*;
use crate::performance::types::{digest, BlockBinding, Status, TextRevision};
use crate::speech::{acting::language::{key, Selection}, api, project::SpeechProject, storage};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const OPERATION: &str = "performance/reading";

#[derive(Default, Clone)]
pub(super) struct History(Arc<Mutex<HashMap<Uuid, Undo>>>);

impl History {
    pub(super) fn forget(&self, nonce: Uuid) -> Result<(), Response> {
        self.0.lock().map_err(|_| failure("acting_unavailable"))?.remove(&nonce);
        Ok(())
    }
}

#[derive(Clone)]
struct Undo {
    operation: Uuid,
    revision: u64,
    binding: BlockBinding,
    selected: String,
    after: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Select(Box<Selection>),
    Clear { selected: TextRevision },
    Undo { operation: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draft {
    expected_revision: u64,
    action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Commit {
    draft: Draft,
    request_id: String,
    preview_id: String,
    confirmed: bool,
}

fn failure(error: &str) -> Response {
    match error {
        "acting_forbidden" => denied(),
        "bad_request" => app::refuse(StatusCode::BAD_REQUEST, "bad_request", "reading"),
        "not_found" => app::refuse(StatusCode::NOT_FOUND, "not_found", "block"),
        "inapplicable" => app::refuse(StatusCode::UNPROCESSABLE_ENTITY, "reading_inapplicable", "reading"),
        "request_conflict" => changed(),
        value if value.starts_with(app::PROJECT_CHANGED) => changed(),
        _ => app::refuse(StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "reading"),
    }
}

fn status(error: Status) -> String {
    match error {
        Status::Invalid => "bad_request",
        Status::Stale => "request_conflict",
        Status::Inapplicable => "inapplicable",
    }.into()
}

type Body<T> = Result<Json<T>, axum::extract::rejection::JsonRejection>;

pub(crate) async fn preview(
    State(state): State<AppState>, Path((pid, bid)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, headers: HeaderMap, body: Body<Draft>,
) -> Result<Response, Response> {
    let Json(draft) = body.map_err(|_| failure("bad_request"))?;
    handle(state, pid, bid, expected, headers, draft, None).await
}

pub(crate) async fn commit(
    State(state): State<AppState>, Path((pid, bid)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, headers: HeaderMap, body: Body<Commit>,
) -> Result<Response, Response> {
    let Json(action) = body.map_err(|_| failure("bad_request"))?;
    let id = Uuid::parse_str(&action.request_id).map_err(|_| failure("bad_request"))?;
    if id.is_nil() || id.to_string() != action.request_id || action.preview_id.len() != 64
        || !action.preview_id.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(failure("bad_request"));
    }
    if !action.confirmed {
        return Err(failure("inapplicable"));
    }
    handle(state, pid, bid, expected, headers, action.draft, Some((id, action.preview_id))).await
}

fn binding<'a>(book: &'a SpeechProject, bid: &str) -> Option<&'a BlockBinding> {
    book.performance.iter().flat_map(|d| d.bindings.iter().flatten()).find(|b| b.block_id == bid)
}

async fn handle(
    state: AppState, pid: String, bid: String, expected: Option<u64>, headers: HeaderMap,
    draft: Draft, write: Option<(Uuid, String)>,
) -> Result<Response, Response> {
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let revision = draft.expected_revision;
    if expected.is_none() || revision >= (1 << 53) - 1 {
        return Err(failure("bad_request"));
    }
    if expected != Some(revision) {
        return Err(changed());
    }
    let result = app::joined(tokio::task::spawn_blocking(app::carry(move || {
        let workspace = &state.workspace;
        let work = |snapshot: &storage::Recovery| -> Result<Value, String> {
            state.acting_leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
            if !state.acting.current().m1 || crate::speech::say::archive::card(workspace, &pid).is_some() {
                return Err("acting_forbidden".into());
            }
            if app::project_revision_at(&workspace.join(&pid))? != revision {
                return Err("request_conflict".into());
            }
            let mut book = storage::load_snapshot(workspace, &pid, snapshot)?;
            book.validate_performance_pid(&pid).map_err(|_| "acting_forbidden")?;
            let block = book.blocks().find(|b| b.id == bid && !b.hidden && !b.text.trim().is_empty())
                .cloned().ok_or("not_found")?;
            let paths = api::paths(&state);
            let recipe = |book: &SpeechProject| -> Result<_, String> {
                let dictionary = crate::text::pron_dict::compiled_with_global(&paths.repo_root, &book.dictionary)?;
                let profile = crate::engines::models::try_load_selection(&paths.models_root).map_err(|e| e.to_string())?;
                let engine = book.engine_of(&block);
                Ok(digest(&json!([dictionary.content_key(), engine, profile[engine], profile["device_selection"]["tts_backend"],
                    profile["tts_backend"], profile["qwen_tts_quant"], profile["tts_provider"],
                    profile["google_tts_model"], profile["or_tts_model"]]).to_string()))
            };
            let recipe_before = recipe(&book)?;
            let inputs = digest(&json!([pid, bid, nonce.to_string(), draft, book, recipe_before]).to_string());
            let mut undo = None;
            let mut reply = json!({
                "block_id":bid, "rev":revision, "saved":false, "m2":false, "annotation_only":true,
                "reading":null, "language_plan":null, "engine_range":null, "map_version":null
            });
            let restored;
            let selection = match &draft.action {
                Action::Select(choice) => Some(choice.as_ref()),
                Action::Clear { selected } => {
                    let current = binding(&book, &bid).ok_or("request_conflict")?;
                    let reading = current.reading.as_ref().ok_or("request_conflict")?;
                    if &reading.selected != selected {
                        return Err("request_conflict".into());
                    }
                    if let Some((operation, _)) = &write {
                        undo = Some(Undo {
                            operation: *operation, revision: revision + 1, binding: current.clone(),
                            selected: book.reading_revisions.get(&key(selected)).ok_or("request_conflict")?.clone(),
                            after: String::new(),
                        });
                    }
                    None
                }
                Action::Undo { operation } => {
                    let old = state.acting_leases.readings.0.lock().map_err(|_| "acting_unavailable")?
                        .get(&nonce).cloned().ok_or("request_conflict")?;
                    if old.operation.to_string() != *operation || old.revision != revision || old.binding.block_id != bid
                        || old.after != digest(&json!([book.performance, book.reading_revisions]).to_string())
                    {
                        return Err("request_conflict".into());
                    }
                    let reading = old.binding.reading.as_ref().ok_or("request_conflict")?;
                    restored = old.binding.language_plan.as_ref().map(|plan| Selection {
                        original: reading.original.clone(), selected: reading.selected.clone(), text: old.selected.clone(),
                        approved: reading.approved, requires_translation: reading.requires_translation,
                        language_plan: plan.clone(),
                        language_confirmed: true, focus: None,
                    });
                    undo = Some(old);
                    restored.as_ref()
                }
            };
            if let Some(choice) = selection {
                let preview = choice.prepare(&paths, &book, &block).map_err(status)?;
                book.replace_reading(&block, Some((&preview.reading, &choice.language_plan, &choice.text))).map_err(status)?;
                reply["reading"] = json!(preview.reading);
                reply["language_plan"] = json!(choice.language_plan);
                reply["engine_range"] = json!(preview.range);
                reply["map_version"] = json!(preview.mapped.map.version);
                reply["engine_text"] = json!(preview.mapped.engine_text);
                reply["selected_text"] = json!(choice.text);
            } else if matches!(&draft.action, Action::Clear { .. }) {
                book.replace_reading(&block, None).map_err(status)?;
                if let Some(old) = &mut undo {
                    old.after = digest(&json!([book.performance, book.reading_revisions]).to_string());
                }
            }
            if matches!(&draft.action, Action::Undo { .. }) {
                let old = undo.take().ok_or("request_conflict")?;
                let reading = old.binding.reading.as_ref().ok_or("request_conflict")?;
                if selection.is_none() {
                    if reading.original.digest != digest(&block.text) || reading.selected.digest != digest(&old.selected) {
                        return Err("request_conflict".into());
                    }
                    book.reading_revisions.insert(key(&reading.original), block.text.clone());
                    book.reading_revisions.insert(key(&reading.selected), old.selected.clone());
                    reply["reading"] = json!(reading);
                    reply["selected_text"] = json!(old.selected);
                } else if reply["reading"] != json!(reading) {
                    return Err("request_conflict".into());
                }
                let target = book.performance.iter_mut().flat_map(|d| d.bindings.iter_mut().flatten())
                    .find(|b| b.block_id == bid).ok_or("request_conflict")?;
                *target = old.binding;
            }
            book.validate_performance_in(Some(&paths.repo_root), Some(&paths.models_root)).map_err(|_| "inapplicable")?;
            let preview_id = digest(&json!([inputs, reply]).to_string());
            reply["preview_id"] = json!(preview_id);
            if let Some((id, supplied)) = &write {
                if *supplied != preview_id {
                    return Err("request_conflict".into());
                }
                let ticket = lease::Ticket::begin(&state, owner.clone(), nonce, revision, OPERATION, *id, preview_id.as_bytes())?
                    .ok_or("request_conflict")?;
                let mut history = state.acting_leases.readings.0.lock().map_err(|_| "acting_unavailable")?;
                ticket.commit_locked(&state, || {
                    if recipe(&book)? != recipe_before {
                        return Err("request_conflict".into());
                    }
                    storage::save_snapshot(workspace, &pid, &book, snapshot, storage::Media::None)
                })?;
                history.remove(&nonce);
                if let Some(old) = undo {
                    history.insert(nonce, old);
                    reply["undo_operation"] = json!(id.to_string());
                }
                reply["saved"] = json!(true);
                reply["rev"] = json!(revision + 1);
            } else {
                state.acting_leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
                if app::project_revision_at(&workspace.join(&pid))? != revision || recipe(&book)? != recipe_before {
                    return Err("request_conflict".into());
                }
            }
            Ok(reply)
        };
        if write.is_some() {
            storage::with_write_snapshot(workspace, &pid, work)
        } else {
            storage::with_snapshot_lock(workspace, &pid, false, work)
        }
    })).await)?;
    let mut response = Json(result.map_err(|error| failure(&error))?).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::{self, project};
    use crate::text::pron_dict;
    use std::fs;
    use tower::ServiceExt;

    fn draft(id: &str, source: &str, selected: &str) -> Value {
        let example: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
        let mut language = example["plans"][0]["snapshot"]["languagePlan"].clone();
        language["segments"] = json!([]);
        json!({"expected_revision":1, "action":{"select":{
            "original":{"id":id,"rev":1,"digest":digest(source)},
            "selected":{"id":"edition","rev":2,"digest":digest(selected)},
            "text":selected,"approved":true,"requires_translation":false,
            "language_plan":language,"language_confirmed":true
        }}})
    }

    #[tokio::test]
    async fn protected_edges_and_adjacent_languages_use_real_preparation() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let paths = api::paths(&state);
        let mut book = project::from_text("book", "Автор", "A");
        book.settings.auto_stress = false;
        book.settings.engine = "higgs".into();
        book.dictionary.push(pron_dict::Entry {
            id: "rule".into(), find: "New York".into(), say: "город".into(), ..Default::default()
        });
        let block = &book.chapters[0].blocks[0];
        let prepare = |text: &str, from: u32, expected: &str, mixed: bool| {
            let mut draft = draft(&block.id, &block.text, text);
            let choice = &mut draft["action"]["select"];
            choice["focus"] = json!({"from":from,"to":from + expected.chars().count() as u32,"expected":expected});
            if mixed {
                let lang = json!({"source":"segment","selected":"zh-Hans","effective":"zh-Hans"});
                let plan = &mut choice["language_plan"];
                plan["segments"] = json!([{"from":3,"to":5,"expected":"中文",
                    "speechLang":lang,"textLang":lang,"profile":plan["profile"]}]);
            }
            let selection: Selection = serde_json::from_value(choice.clone()).unwrap();
            selection.prepare(&paths, &book, block).map(|p| p.range.unwrap())
        };
        for (text, from, expected) in [
            ("a\r\nb", 0, "a\r"), ("e\u{301}", 0, "e"), ("\u{1f469}\u{200d}\u{1f4bb}", 0, "\u{1f469}"),
            ("42", 0, "4"), ("[pause 50] слово", 1, "pause"), ("New York", 4, "York"),
            ("[[abc]]", 2, "a"),
        ] {
            assert_eq!(prepare(text, from, expected, false), Err(Status::Inapplicable), "{text}");
        }
        assert_eq!(prepare("кот中文", 3, "中文", true), Ok([4, 6]));
        assert_eq!(prepare("кот中文", 0, "кот中文", true), Err(Status::Inapplicable));
    }

    #[tokio::test]
    async fn role_overrides_project_and_only_an_explicit_block_can_override_role() {
        use crate::performance::types::LanguageSource;

        let root = tempfile::tempdir().unwrap();
        let paths = api::paths(&AppState::new(root.path()));
        let mut book = project::from_text("book", "Автор", "A");
        book.settings.lang = "en".into();
        book.settings.auto_stress = false;
        book.chapters[0].blocks[0].lang.clear();
        book.chapters[0].blocks[0].speaker = "A".into();
        let example: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
        book.performance = Some(serde_json::from_value(json!({
            "schema":1, "characters":example["characters"]
        })).unwrap());
        let block = &book.chapters[0].blocks[0];
        let value = draft(&block.id, &block.text, "кот");
        let mut choice: Selection = serde_json::from_value(value["action"]["select"].clone()).unwrap();
        choice.language_plan.speech_lang.source = LanguageSource::Character;
        assert!(choice.prepare(&paths, &book, block).is_ok());
        choice.language_plan.speech_lang.source = LanguageSource::Project;
        choice.language_plan.speech_lang.effective = "en".into();
        choice.language_plan.speech_lang.selected = "en".into();
        choice.language_plan.speech_lang.engine_code = Some("en".into());
        assert!(matches!(choice.prepare(&paths, &book, block), Err(Status::Inapplicable)));
        choice.language_plan.speech_lang.source = LanguageSource::Block;
        assert!(choice.prepare(&paths, &book, block).is_ok());
        choice.language_plan.speech_lang.effective = "auto".into();
        assert!(matches!(choice.prepare(&paths, &book, block), Err(Status::Inapplicable)));
    }

    #[tokio::test]
    async fn preview_is_read_only_and_undo_requires_its_own_snapshot() {
        if !crate::mcp::isolated_test("speech::acting_api::reading::tests::preview_is_read_only_and_undo_requires_its_own_snapshot") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let mut book = project::from_text("book", "Автор", "A");
        book.settings.auto_stress = false;
        let pid = "book";
        let bid = book.chapters[0].blocks[0].id.clone();
        speech::save(&workspace, pid, &book).unwrap();
        let file = speech::project_path(&workspace, pid);
        let before = fs::read(&file).unwrap();
        let api = crate::build_router(state);
        let open = AppState::author_performance_request(8797, pid, "edit", None, None, false).unwrap();
        let response = api.clone().oneshot(open).await.unwrap();
        let nonce = response.headers()[NONCE].to_str().unwrap().to_owned();
        let post = |rev, suffix: &str, body: Value, status: StatusCode| {
            let mut req = AppState::author_performance_request(8797, pid, "edit", Some(&nonce), Some(rev), false).unwrap();
            *req.uri_mut() = format!("/projects/{pid}/blocks/{bid}/performance/reading{suffix}").parse().unwrap();
            *req.method_mut() = axum::http::Method::POST;
            req.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            *req.body_mut() = axum::body::Body::from(body.to_string());
            let router = api.clone();
            async move {
                let response = router.oneshot(req).await.unwrap();
                let code = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
                assert_eq!(code, status, "{}", String::from_utf8_lossy(&bytes));
                serde_json::from_slice::<Value>(&bytes).unwrap()
            }
        };
        let commit = |draft: &Value, preview: &Value| json!({
            "draft":draft,"preview_id":preview["preview_id"],"confirmed":true,"request_id":Uuid::new_v4().to_string()
        });
        let draft = draft(&bid, "Автор", "кот кот");
        let mut events = app::subscribe_project_events();
        for (editor, agent) in [("other", false), ("edit", true)] {
            let mut req = AppState::author_performance_request(8797, pid, editor, Some(&nonce), Some(1), false).unwrap();
            *req.uri_mut() = format!("/projects/{pid}/blocks/{bid}/performance/reading/preview").parse().unwrap();
            *req.method_mut() = axum::http::Method::POST;
            req.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            if agent {
                req.headers_mut().insert("x-speech-agent", HeaderValue::from_static("1"));
            }
            *req.body_mut() = axum::body::Body::from(draft.to_string());
            assert_eq!(api.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        post(2, "/preview", draft.clone(), StatusCode::CONFLICT).await;
        post(1, "/preview", json!({}), StatusCode::BAD_REQUEST).await;
        for field in ["approved", "language_confirmed"] {
            let mut invalid = draft.clone();
            invalid["action"]["select"][field] = json!(false);
            post(1, "/preview", invalid, StatusCode::UNPROCESSABLE_ENTITY).await;
        }
        let preview = post(1, "/preview", draft.clone(), StatusCode::OK).await;
        assert_eq!(preview["saved"], false);
        let mut invalid = commit(&draft, &preview);
        invalid["confirmed"] = json!(false);
        post(1, "", invalid, StatusCode::UNPROCESSABLE_ENTITY).await;
        pron_dict::save_global(root.path(), &[pron_dict::Entry {
            id: "rule".into(), find: "кот".into(), say: "лев".into(), ..Default::default()
        }]).unwrap();
        post(1, "", commit(&draft, &preview), StatusCode::CONFLICT).await;
        let fresh = post(1, "/preview", draft.clone(), StatusCode::OK).await;
        assert_ne!(fresh["map_version"], preview["map_version"]);
        assert_eq!(fs::read(&file).unwrap(), before);
        while !events.is_empty() {
            let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
            assert_ne!(event["pid"], pid);
        }
        let saved = post(1, "", commit(&draft, &fresh), StatusCode::OK).await;
        assert_eq!(saved["saved"], true);
        let chosen = speech::load(&workspace, pid).unwrap();
        assert_eq!(chosen.reading_revisions["edition@2"], "кот кот");
        assert_eq!(chosen.chapters[0].blocks[0].text, "Автор");
        let clear = json!({"expected_revision":2,"action":{"clear":{"selected":saved["reading"]["selected"]}}});
        let preview = post(2, "/preview", clear.clone(), StatusCode::OK).await;
        let cleared = post(2, "", commit(&clear, &preview), StatusCode::OK).await;
        assert!(speech::load(&workspace, pid).unwrap().reading_revisions.is_empty());
        let mut undo = json!({"expected_revision":3,"action":{"undo":{"operation":Uuid::new_v4().to_string()}}});
        post(3, "/preview", undo.clone(), StatusCode::CONFLICT).await;
        undo["action"]["undo"]["operation"] = cleared["undo_operation"].clone();
        let preview = post(3, "/preview", undo.clone(), StatusCode::OK).await;
        post(3, "", commit(&undo, &preview), StatusCode::OK).await;
        let restored = speech::load(&workspace, pid).unwrap();
        assert_eq!(restored.reading_revisions, chosen.reading_revisions);
        assert_eq!(restored.performance, chosen.performance);
    }
}
