//! Маршруты проектов: создать (Speech из текста), список, проект со статусами блоков, запись целиком (ревизии Dub:
//! 409 на чужую правку), удаление в корзину системы, синтез и экспорт задачами, звук дублей и файлов экспорта.

pub(crate) use super::naming::safe_file;

use super::say::archive::{self, Scope};
use super::storage::with_snapshot_lock;
use crate::app::{joined, project_revision_at, refuse, PROJECT_CHANGED};
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::path::Path;

use axum::extract::{Path as AxPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

mod speech_jobs {
    pub(super) use crate::speech::jobs::*;
    pub(super) use crate::speech::jobs::scoped_ab_takes as ab_takes;
}

use crate::speech::jobs::SpeechPaths;
use crate::speech::project as sp;
use crate::speech::project::SpeechProject;
use crate::{jobs, AppState};

mod actions;
mod books;
pub(super) mod exports;
mod ipa_annotations;
pub(crate) use super::stress_audition::{stress_preview, stress_words};
pub(crate) use ipa_annotations::{get as ipa_get, post as ipa_post};
mod package_upload;
mod parameter_bounds;
mod project_input;
mod project_list;
use project_list::summary;
mod takes;
mod tracks;

pub(crate) async fn ipa_suggestions(
    State(state): State<AppState>, AxPath((pid, bid)): AxPath<(String, String)>,
    axum::Extension(super::acting_api::Expected(expected)): axum::Extension<super::acting_api::Expected>,
    headers: axum::http::HeaderMap,
    #[cfg(test)] gate: Option<axum::Extension<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    body: Result<axum::body::Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    use super::{ipa_annotations as notes, storage};
    use crate::app;

    if app::agent::by_agent(&headers) || app::current_actor() != "window:main" {
        return refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let Some(rev) = expected else {
        return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision");
    };
    if !crate::platform::workspace::is_pid(&pid) || bid.trim().is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "target");
    }
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(error) => return refuse(error.status(), "bad_request", "body"),
    };
    let request = match notes::suggestions::parse(&bytes) {
        Ok(request) => request,
        Err(code) => return refuse(StatusCode::BAD_REQUEST, code, "body"),
    };
    let local = request.include_local_stress_hints;
    let owner = notes::suggestions::stress_hints::consent(&state.workspace, &pid, &bid, local);
    let alive = std::sync::Arc::downgrade(&owner);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let repo = state.repo_root.clone();
    let epoch = local.then(|| crate::model_storage::movement_epoch(&repo));
    let worker = tokio::task::spawn_blocking(app::carry(move || -> Result<Value, String> {
        let workspace = &state.workspace;
        let dir = workspace.join(&pid);
        let check_revision = || -> Result<(), String> {
            if project_revision_at(&dir)? != rev { return Err(PROJECT_CHANGED.into()); }
            Ok(())
        };
        if archive::card(workspace, &pid).is_some() { return Err("protected IPA block".into()); }
        let book = with_snapshot_lock(workspace, &pid, false, |snapshot| {
            check_revision()?;
            notes::check_identity(workspace, &pid)?;
            let path = super::project_path(workspace, &pid);
            let exists = match snapshot.get(&path) {
                Some(previous) => previous.is_some(),
                None => path.try_exists().map_err(|_| "invalid document")?,
            };
            if !exists { return Err("missing IPA project".into()); }
            let book = storage::load_snapshot(workspace, &pid, snapshot)?;
            check_revision()?;
            if !notes::target(&book, &bid)?.1 { return Err("protected IPA block".into()); }
            Ok(book)
        })?;
        let mut reply = notes::suggestions::propose(&pid, &book, &bid, rev, &request)?;
        if local {
            check_revision()?;
            let last = std::cell::Cell::new(std::time::Instant::now());
            notes::suggestions::stress_hints::attach(&state.repo_root, &state.models_root, &request, &mut reply, || {
                if !alive.upgrade().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
                    || tokio::time::Instant::now() >= deadline {
                    return Err("request_expired");
                }
                if epoch == Some(None) || Some(crate::model_storage::movement_epoch(&state.repo_root)) != epoch {
                    return Err("storage_changed");
                }
                if last.get().elapsed() >= std::time::Duration::from_millis(50) {
                    check_revision().map_err(|_| PROJECT_CHANGED)?;
                    last.set(std::time::Instant::now());
                }
                Ok(())
            })?;
        }
        #[cfg(test)]
        if let Some(axum::Extension(gate)) = gate {
            gate();
        }
        with_snapshot_lock(workspace, &pid, false, |_| check_revision())?;
        Ok(reply)
    }));
    let result = if local {
        match tokio::time::timeout_at(deadline, worker).await {
            Ok(result) if tokio::time::Instant::now() < deadline => result,
            _ => return refuse(StatusCode::REQUEST_TIMEOUT, "request_expired", "deadline"),
        }
    } else { worker.await };
    if local && (epoch == Some(None) || Some(crate::model_storage::movement_epoch(&repo)) != epoch) {
        return refuse(StatusCode::CONFLICT, "storage_changed", "models");
    }
    if local && !owner.load(std::sync::atomic::Ordering::Acquire) {
        return refuse(StatusCode::CONFLICT, "request_expired", "selection");
    }
    match result {
        Ok(Ok(value)) => ([("x-project-rev", rev.to_string())], Json(value)).into_response(),
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "revision"),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) => match e.as_str() {
            "protected IPA block" => refuse(StatusCode::FORBIDDEN, "protected_block", "block"),
            "storage_changed" | "input_changed" => refuse(StatusCode::CONFLICT, "storage_changed", "models"),
            "missing IPA project" | "missing IPA block" => refuse(StatusCode::NOT_FOUND, "not_found", "target"),
            "unsupported_language" => refuse(StatusCode::BAD_REQUEST, "unsupported_language", "block"),
            "limit" | "invalid_selection" | "invalid_stress" | "markup" | "overlap" =>
                refuse(StatusCode::BAD_REQUEST, "bad_request", &e),
            _ => refuse(StatusCode::INTERNAL_SERVER_ERROR, "ipa_unavailable", "snapshot"),
        },
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "ipa_unavailable", "worker"),
    }
}

pub use actions::{ab, auto_cast, check, export_check, fix, fragment, lint, quality, timeline};
pub use books::{book_chapter, book_preview, cancel_book_import, from_book};
pub use exports::{export, export_file, export_reveal, export_save_as, exports_list, exports_to_folder, renders, save_export};
pub use project_input::{create, from_subtitles, replace_text};
pub use takes::{media_file, media_peaks, own_ref, take_file, take_peaks};
pub use tracks::{music_studios, tracks_import, tracks_music, tracks_upload};

#[cfg(test)]
mod suggestion_tests {
    use super::*;
    use crate::speech::{preparation, storage};
    use tower::ServiceExt;

    #[tokio::test]
    async fn exact_snapshot_only() {
        if !crate::mcp::isolated_test("speech::api::suggestion_tests::exact_snapshot_only") { return; }
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let api = crate::build_router(state.clone());
        let mut project = crate::speech::from_text("Book", "мука", "Reader");
        project.settings.lang = "en".into();
        let block = &mut project.chapters[0].blocks[0];
        block.id = "line".into();
        block.lang = "ru".into();
        block.text = "мука\u{1f600}\r\nмука и\u{306}од".into();
        storage::save(&state.workspace, "book", &project).unwrap();
        let file = crate::speech::project_path(&state.workspace, "book");
        let before = std::fs::read(&file).unwrap();
        let prepared = || {
            let project = storage::load(&state.workspace, "book").unwrap();
            let block = project.blocks().next().unwrap();
            let paths = paths(&state);
            let opts = preparation::opts(&paths, &project, project.lang_of(block), project.engine_of(block), None, &[], false);
            serde_json::to_value(preparation::prepare(&block.text, &opts).unwrap()).unwrap()
        };
        let original = prepared();
        let jobs = state.jobs.list(None).await;
        let request = |rev| AppState::author_ipa_suggestions_request(8797, "book", "line", rev,
            json!({"selection":{"start":7,"end":11,"source":"мука"}})).unwrap();
        let response = api.clone().oneshot(request(1)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-project-rev"], "1");
        let bytes = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["rev"], 1);
        assert_eq!(result["pieces"][0]["start"], 7);
        assert_eq!(result["pieces"][0]["options"].as_array().unwrap().len(), 2);
        let source = "и\u{306}од";
        let select = |vowel: usize| AppState::author_ipa_suggestions_request(8797, "book", "line", 1,
            json!({"selection":{"start":12,"end":16,"source":source},
                "choices":[{"start":12,"end":16,"source":source,"vowel":vowel}]})).unwrap();
        let response = api.clone().oneshot(select(0)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
        let chosen: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(chosen["selection"]["source"], source);
        assert_eq!(chosen["pieces"][0]["vowels"], json!([{"vowel":0,"start":14}]));
        assert_eq!(api.clone().oneshot(select(1)).await.unwrap().status(), StatusCode::BAD_REQUEST);
        for body in [
            json!({"selection":{"start":6,"end":11,"source":"мука"}}),
            json!({"selection":{"start":7,"end":11,"source":"мука"},"choices":[
                {"start":0,"end":4,"source":"мука","vowel":0}
            ]}),
            json!({"selection":{"start":7,"end":11,"source":"мука"},"include_local_stress_hints":"true"}),
        ] {
            let invalid = AppState::author_ipa_suggestions_request(8797, "book", "line", 1, body).unwrap();
            assert_eq!(api.clone().oneshot(invalid).await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        let hints = || AppState::author_ipa_suggestions_request(8797, "book", "line", 1,
            json!({"selection":{"start":7,"end":11,"source":"мука"},"include_local_stress_hints":true})).unwrap();
        let response = api.clone().oneshot(hints()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
        let local: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(local["local_stress_sources"].as_array().unwrap().len(), 3);
        assert_eq!(local["pieces"], result["pieces"]);
        let mut absent = request(1);
        absent.headers_mut().remove("x-project-rev");
        assert_eq!(api.clone().oneshot(absent).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let mut duplicate = request(1);
        duplicate.headers_mut().append("x-project-rev", "1".parse().unwrap());
        assert_eq!(api.clone().oneshot(duplicate).await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(api.clone().oneshot(request(0)).await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(before, std::fs::read(file).unwrap());
        assert_eq!(original, prepared());
        assert_eq!(jobs, state.jobs.list(None).await);

        let workspace = state.workspace.clone();
        let mut changed = project;
        changed.settings.lang = "ru".into();
        changed.chapters[0].blocks[0].lang = "en".into();
        let mut racing = hints();
        let gate: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
            storage::save(&workspace, "book", &changed).unwrap();
        });
        racing.extensions_mut().insert(gate);
        let response = api.clone().oneshot(racing).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["error"], PROJECT_CHANGED);
        assert_eq!(api.oneshot(request(2)).await.unwrap().status(), StatusCode::BAD_REQUEST);
    }
}

pub fn paths(st: &AppState) -> SpeechPaths {
    SpeechPaths {
        repo_root: st.repo_root.clone(),
        workspace: st.workspace.clone(),
        voices_dir: st.voices_dir.clone(),
        models_root: st.models_root.clone(),
    }
}

/// Окно получает проект без словаря: он бывает в сотню тысяч записей и грузится отдельно, когда открыт. Ключи блоков
/// при этом считаются по полному словарю, иначе готовые дубли выглядели бы устаревшими.
fn shown(p: &SpeechPaths, pid: &str, project: &SpeechProject) -> Value {
    let _pass = crate::voices::voxcpm_profile::render_pass();
    let silent = speech_jobs::output_silence(p, project);
    let (keys, fits) = speech_jobs::editor_keys_and_fits(p, pid, project, silent.as_ref().ok());
    let mut thin = project.clone();
    thin.dictionary = Vec::new();
    let mut value = sp::status_snapshot(&thin, &keys, Some(&fits));
    for id in speech_jobs::stale_matches(p, pid, project, &keys) {
        value["status"][&id]["state"] = json!("stale");
    }
    let mut adapters = std::collections::HashMap::new();
    for block in project.blocks() {
        if let Some(id) = project.voxcpm_adapter(block) {
            let result = adapters.entry(id).or_insert_with(|| {
                crate::voices::voxcpm_apply::Route::capture(&p.repo_root, &p.models_root, id)
            });
            if let Err(reason) = result {
                value["status"][&block.id]["voxcpm_adapter_error"] = json!(reason);
            }
        }
    }
    if crate::app::current_actor() != "agent" {
        let managed = project.managed_takes();
        if !managed.is_empty() {
            value["_managed_takes"] = Value::Array(managed);
        }
    }
    match silent {
        Ok(ids) => {
            for id in ids {
                let status = &mut value["status"][&id];
                status["state"] = json!("skipped");
                status.as_object_mut().expect("block status").remove("fit");
            }
        }
        Err(error) => value["dictionary_error"] = json!(error),
    }
    value
}

pub(super) fn duplicate_reply(p: &SpeechPaths, pid: &str, project: &SpeechProject, ids: &[String]) -> Result<String, String> {
    let view = shown(p, pid, project);
    serde_json::to_string(&json!({"ids":ids, "project":view})).map_err(|e| e.to_string())
}

fn read_snapshot<T>(
    workspace: &Path,
    pid: &str,
    render: impl FnOnce(Value, std::fs::Metadata) -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    read_document(workspace, pid, true, |text, metadata, _| {
        let path = crate::speech::project_path(workspace, pid);
        let value = serde_json::from_str(text).map_err(|e| format!("{}: {e}", path.display()))?;
        render(value, metadata)
    })
}

fn read_document<T>(
    workspace: &Path,
    pid: &str,
    allow_recovery: bool,
    render: impl FnOnce(&str, std::fs::Metadata, &super::storage::Recovery) -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    super::storage::with_snapshot_lock(workspace, pid, allow_recovery, |plan| {
        let dir = workspace.join(pid);
        let before = project_revision_at(&dir)?;
        let path = crate::speech::project_path(workspace, pid);
        let failed = |error: std::io::Error| format!("{}: {error}", path.display());
        let snapshot = match plan.get(&path) {
            Some(None) => Ok(None),
            Some(Some((bytes, metadata))) => {
                let text = std::str::from_utf8(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
                render(text, metadata.clone(), plan)
            }
            None => {
                let mut file = match std::fs::File::open(&path) {
                    Ok(file) => file,
                    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(failed(error)),
                };
                let mut text = String::new();
                #[cfg(test)]
                AppState::count_project_read(&path);
                file.read_to_string(&mut text).map_err(failed)?;
                let metadata = file.metadata().map_err(failed)?;
                // An open handle can block a concurrent Listening replacement on Windows.
                drop(file);
                render(&text, metadata, plan)
            }
        };
        // Listening saves use revisions but do not take the Speech writer.
        if project_revision_at(&dir)? != before {
            return Err(format!("{PROJECT_CHANGED}: project {pid} changed during read"));
        }
        snapshot
    })
}

/// GET /projects — проекты Speech и Listening, новые первыми.
pub async fn list(State(st): State<AppState>, Query(query): Query<Vec<(String, String)>>) -> Response {
    let scope = match Scope::parse(&query, Scope::Library) {
        Ok(scope) => scope,
        Err(error) => return error,
    };
    let p = paths(&st);
    let workspace = p.workspace.clone();
    let jobs = st.jobs.clone();
    let res = joined(tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let mut out = Vec::new();
        let mut errors = Vec::new();
        let entries = match std::fs::read_dir(&p.workspace) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(json!({ "projects": [] })),
            Err(e) => return Err(format!("{}: {e}", p.workspace.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Some(pid) = name.to_str().filter(|id| sp::is_pid(id)) else { continue };
            if !entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                continue;
            }
            match summary(&p, pid, scope) {
                Ok(Some(card)) => out.push(card),
                Ok(None) => {}
                Err(error) if error == AppState::IMPORT_PENDING || error.starts_with(PROJECT_CHANGED) => {}
                Err(error) => errors.push(json!({ "pid": pid, "detail": error })),
            }
        }
        out.sort_by_key(|v| std::cmp::Reverse(v["mtime"].as_u64().unwrap_or(0)));
        let mut response = json!({ "projects": out });
        if !errors.is_empty() {
            response["errors"] = Value::Array(errors);
        }
        Ok(response)
    })
    .await);
    match res {
        Ok(Ok(mut v)) => {
            if let Some(projects) = v.get_mut("projects").and_then(Value::as_array_mut) {
                for card in projects {
                    if card.get("live").is_none() {
                        continue;
                    }
                    let Some(pid) = card["pid"].as_str().map(str::to_owned) else { continue };
                    let busy = archive::busy(&workspace, &jobs, &pid).await;
                    card["live"]["busy"] = json!(busy);
                }
            }
            Json(v).into_response()
        }
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "list_failed", e),
        Err(r) => r,
    }
}

/// GET /projects/{pid} — проект Speech со статусами блоков (Listening — как записан).
pub async fn get(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "no_project", format!("bad project id {pid}"));
    }
    let p = paths(&st);
    let id = pid.clone();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        read_document(&p.workspace, &id, false, |text, _, snapshot| {
            let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
            if v.get("kind").and_then(Value::as_str) != Some(sp::KIND) {
                if v.get("ipa_annotations").is_some() || v.get("pinyin_receipts").is_some() {
                    return Err("invalid project kind".into());
                }
                return Ok(Some((v, None)));
            }
            let mut project: SpeechProject = serde_json::from_str(text).map_err(|e| e.to_string())?;
            super::storage::attach_verified_dictionary(&p.workspace.join(&id), &mut project, snapshot)?;
            super::drama_ipa_receipt::reopen(&p, &id, &project)?;
            Ok(Some((Value::Null, Some(project))))
        }).map(|snapshot| snapshot.map(|(raw, project)| project.map_or(raw, |project| shown(&p, &id, &project))))
    }))
    .await);
    match res {
        Ok(Ok(Some(v))) => Json(v).into_response(),
        Ok(Ok(None)) => refuse(StatusCode::NOT_FOUND, "no_project", t!("speech-no-project", pid = pid)),
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, e),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "no_project", e),
        Err(r) => r,
    }
}

pub(super) fn parse_put(mut body: Value) -> serde_json::Result<SpeechProject> {
    // Even a malformed client snapshot is irrelevant: only the locked project can supply it.
    if let Some(chapters) = body.get_mut("chapters").and_then(Value::as_array_mut) {
        for chapter in chapters {
            let Some(blocks) = chapter.get_mut("blocks").and_then(Value::as_array_mut) else { continue };
            for block in blocks {
                let Some(takes) = block.get_mut("takes").and_then(Value::as_array_mut) else { continue };
                for take in takes.iter_mut().filter_map(Value::as_object_mut) {
                    take.remove("origin");
                    take.remove("comparison");
                    take.remove("key_recording");
                    take.remove("metadata_recording");
                    take.remove("recording_rename");
                }
            }
        }
    }
    serde_json::from_value(body)
}

pub(super) fn apply_put(p: &SpeechPaths, mut project: SpeechProject, was: &mut SpeechProject) -> Result<(), String> {
    let _pass = crate::voices::voxcpm_profile::render_pass();
    let mut verified = std::collections::BTreeSet::new();
    let mut check = |new: &crate::engines::tts_host::Params, old: Option<&crate::engines::tts_host::Params>| {
        new.voxcpm_adapter.check()?;
        if let Some(id) = new.voxcpm_adapter.id() {
            if old.and_then(|params| params.voxcpm_adapter.id()) != Some(id) && verified.insert(id.to_owned()) {
                crate::voices::voxcpm_apply::Route::capture(&p.repo_root, &p.models_root, id)?;
            }
        }
        Ok::<_, String>(())
    };
    check(&project.settings.params, Some(&was.settings.params))?;
    for (speaker, params) in &project.cast_params {
        check(params, was.cast_params.get(speaker))?;
    }
    let prior: std::collections::HashMap<_, _> = was.blocks().map(|b| (&b.id, b.params.as_ref())).collect();
    for block in project.blocks() {
        if let Some(params) = &block.params {
            check(params, prior.get(&block.id).copied().flatten())?;
        }
    }
    // Окно присылает проект без словаря (он сохраняется отдельным маршрутом): пустой словарь в теле не трогает
    // сохранённый. Непустой — запись старой версии, ей и следуем.
    if project.dictionary.is_empty() {
        project.dictionary = std::mem::take(&mut was.dictionary);
    }
    sp::reset_moved_checks(&mut project, was);
    project.kind = sp::KIND.into();
    speech_jobs::reconcile_comparison_names(p, &mut project)?;
    was.check_editor_history(&project)?;
    *was = project;
    Ok(())
}

// A window may rename one existing performance character, never author its evidence. Build the sole
// permitted document from the authoritative snapshot and compare it in full before using it as the PUT baseline.
fn rename_baseline(was: &SpeechProject, parsed: &SpeechProject, window: bool) -> Result<Option<SpeechProject>, String> {
    if parsed.performance == was.performance { return Ok(None); }
    let denied = || "performance and reading revisions are read-only".to_string();
    if !window { return Err(denied()); }
    let old = was.performance.as_ref().and_then(|doc| doc.characters.as_ref()).ok_or_else(denied)?;
    let new = parsed.performance.as_ref().and_then(|doc| doc.characters.as_ref()).ok_or_else(denied)?;
    if old.len() != new.len() { return Err(denied()); }
    let mut changes = Vec::new();
    for role in old {
        let candidate = new.iter().find(|item| item.id == role.id).ok_or_else(denied)?;
        if role.speaker != candidate.speaker { changes.push((&role.id, &candidate.speaker)); }
    }
    if changes.len() != 1 { return Err(denied()); }
    let (id, to) = changes[0];
    let mut baseline = was.clone();
    baseline.rename_role(id, to).map_err(|_| denied())?;
    let same_layout = baseline.chapters.len() == parsed.chapters.len()
        && baseline.chapters.iter().zip(&parsed.chapters).all(|(a, b)| {
            a.id == b.id && a.blocks.len() == b.blocks.len()
                && a.blocks.iter().zip(&b.blocks).all(|(x, y)| x.id == y.id && x.speaker == y.speaker)
        });
    if baseline.performance != parsed.performance || baseline.cast != parsed.cast
        || baseline.cast_engines != parsed.cast_engines || baseline.cast_params != parsed.cast_params
        || baseline.cast_fx != parsed.cast_fx || baseline.characters != parsed.characters || !same_layout
    { return Err(denied()); }
    Ok(Some(baseline))
}

/// PUT /projects/{pid} — проект Speech целиком (окно, undo, агент). Состояние, снятое до чужого сохранения, — 409.
pub async fn put(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if body.get("drama_ipa_mode").is_some() || body.pointer("/settings/drama_ipa_mode").is_some_and(Value::is_null) {
        return refuse(StatusCode::BAD_REQUEST, "bad_project", "drama_ipa_mode");
    }
    if body.get("ipa_annotations").is_some() || body.get("pinyin_receipts").is_some() || body.get("pinyin_receipt").is_some() {
        return refuse(StatusCode::BAD_REQUEST, "bad_project", "read-only field");
    }
    let p = paths(&st);
    let has_performance = body.get("performance").is_some();
    let has_revisions = body.get("reading_revisions").is_some();
    // track() assigns agent first, even when it supplies a window header.
    let rename_window = crate::app::current_actor().starts_with("window:");
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || -> Result<Value, String> {
        // То же критическое сечение, что и у правки проекта (включая PUT /projects/{pid}/dictionary): иначе
        // автосохранение окна, прочитавшее проект до записи словаря, вернуло бы старый словарь поверх нового.
        super::storage::edit_snapshot(&p.workspace, &pid, |was| {
            was.check_submitted_recordings(&body)?;
            let mut parsed = parse_put(body).map_err(|e| e.to_string())?;
            if parsed.settings.drama_ipa_mode != was.settings.drama_ipa_mode
                || (was.settings.drama_ipa_mode.is_some() && (
                    parsed.blocks().map(|b| &b.id).ne(was.blocks().map(|b| &b.id))
                    || parsed.blocks().flat_map(|b| &b.takes).map(|t| &t.drama_ipa_receipt)
                        .ne(was.blocks().flat_map(|b| &b.takes).map(|t| &t.drama_ipa_receipt))
                    || parsed.chapters.first().map(|c| &c.id) != was.chapters.first().map(|c| &c.id)
                ))
            {
                return Err("drama_fixture_changed".into());
            }
            if (has_performance && parsed.performance.is_none())
                || (has_revisions && parsed.reading_revisions != was.reading_revisions)
            {
                return Err("performance and reading revisions are read-only".into());
            }
            let renamed = if has_performance { rename_baseline(was, &parsed, rename_window)? } else { None };
            if !has_performance {
                parsed.performance.clone_from(&was.performance);
            }
            if !has_revisions {
                parsed.reading_revisions.clone_from(&was.reading_revisions);
            }
            if was.performance.is_some() && !parsed.dictionary.is_empty() && parsed.dictionary != was.dictionary {
                return Err("use the project dictionary route".into());
            }
            if let Some(mut baseline) = renamed {
                apply_put(&p, parsed, &mut baseline)?;
                *was = baseline;
                Ok(())
            } else {
                apply_put(&p, parsed, was)
            }
        }).map(|(_, project)| shown(&p, &pid, &project))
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
#[derive(Clone)]
pub(crate) struct TestBin {
    delete: fn(&Path) -> Result<(), String>,
    restore: fn(&Path) -> Result<(), String>,
}

/// DELETE /projects/{pid} — проект в корзину системы (восстанавливается оттуда).
pub async fn delete(
    State(st): State<AppState>,
    AxPath(pid): AxPath<String>,
    #[cfg(test)] bin: Option<axum::Extension<TestBin>>,
) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("bad project id {pid}"));
    }
    let id = pid.clone();
    let workspace = st.workspace.clone();
    let jobs = st.jobs.clone();
    let reservation = match archive::reserve_manual_delete(&workspace, &jobs, &id).await {
        Ok(reservation) => reservation,
        Err(error) => return archive::target_error_response(error),
    };
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        AppState::with_import_writer(&workspace, &id, || with_snapshot_lock(&workspace, &id, false, |snapshot| {
            if snapshot.pending {
                return Err(format!("{PROJECT_CHANGED}: incomplete project snapshot"));
            }
            let dir = workspace.join(&id);
            let document = dir.join("project.json");
            if !document.try_exists().map_err(|e| format!("{}: {e}", document.display()))? {
                return Ok((None, None));
            }
            let outcome = archive::manual_delete_locked(&workspace, &id, reservation.as_ref(), || {
                AppState::delete_with_revision(&dir, || {
                    #[cfg(test)]
                    return (bin.expect("test recycle bin").delete)(&dir);
                    #[cfg(not(test))]
                    trash::delete(&dir).map_err(|e| e.to_string())
                })?;
                Ok(Some(()))
            })?;
            match outcome {
                Ok(deleted) => {
                    if deleted.is_some() {
                        if let Some(reservation) = reservation {
                            reservation.commit();
                        }
                        archive::forget_session(&workspace, &id);
                    }
                    Ok((deleted, None))
                }
                Err(error) => Ok((None, Some(error))),
            }
        }))
    })).await);
    match res {
        Ok(Ok((Some(()), None))) => {
            let by = crate::app::current_actor();
            crate::app::publish(json!({ "changed": "project", "pid": pid, "deleted": true, "by": by }));
            Json(json!({ "deleted": pid })).into_response()
        }
        Ok(Ok((Some(()), Some(error)))) => archive::target_error_response(error),
        Ok(Ok((None, Some(error)))) => archive::target_error_response(error),
        Ok(Ok((None, None))) => refuse(StatusCode::NOT_FOUND, "no_project", t!("speech-no-project", pid = pid)),
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, e),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "delete_failed", e),
        Err(r) => r,
    }
}

/// POST /projects/{pid}/restore — the project deleted last under this id taken back from the system's recycle bin.
pub async fn restore(
    State(st): State<AppState>,
    AxPath(pid): AxPath<String>,
    #[cfg(test)] bin: Option<axum::Extension<TestBin>>,
) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", format!("bad project id {pid}"));
    }
    let id = pid.clone();
    let res = joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        AppState::with_import_writer(&st.workspace, &id, || with_snapshot_lock(&st.workspace, &id, false, |snapshot| {
            if snapshot.pending {
                return Err(format!("{PROJECT_CHANGED}: incomplete project snapshot"));
            }
            let dir = st.workspace.join(&id);
            let mut bin_failed = false;
            let restored = AppState::restore_with_revision_checked(&dir, || {
                #[cfg(test)]
                let result = (bin.expect("test recycle bin").restore)(&dir);
                #[cfg(not(test))]
                let result = restore_from_bin(&dir);
                bin_failed = result.is_err();
                result
            });
            let pin_error = if restored.is_ok() {
                archive::pin_after_restore(&st.workspace, &id).err()
            } else {
                None
            };
            Ok((restored, bin_failed, pin_error))
        }))
    })).await);
    match res {
        Ok(Ok((Ok(()), _, None))) => {
            let by = crate::app::current_actor();
            crate::app::publish(json!({ "changed": "project", "pid": pid, "restored": true, "by": by }));
            Json(json!({ "restored": pid })).into_response()
        }
        Ok(Ok((Ok(()), _, Some(error)))) => {
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "restore_failed", format!("Live marker: {error}"))
        }
        Ok(Ok((Err(e), _, _))) if e.is_already_exists() => refuse(StatusCode::CONFLICT, "project_exists", t!("speech-restore-exists")),
        Ok(Ok((Err(e), bin_failed, _))) => {
            let detail = e.to_string();
            if detail.starts_with(PROJECT_CHANGED) {
                return refuse(StatusCode::CONFLICT, PROJECT_CHANGED, detail);
            }
            let status = if bin_failed { StatusCode::NOT_FOUND } else { StatusCode::INTERNAL_SERVER_ERROR };
            refuse(status, "restore_failed", detail)
        }
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, e),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "restore_failed", e),
        Err(r) => r,
    }
}

/// The item of the system's recycle bin deleted last from `dir`, put back where it was.
#[cfg(not(any(test, target_os = "macos")))]
fn restore_from_bin(dir: &std::path::Path) -> Result<(), String> {
    let item = trash::os_limited::list()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|i| i.original_path() == dir)
        .max_by_key(|i| i.time_deleted)
        .ok_or_else(|| t!("speech-restore-gone"))?;
    trash::os_limited::restore_all([item]).map_err(|e| e.to_string())
}

/// macOS gives programs no way to list the Bin or put an item back from it; Finder's Put Back does it.
#[cfg(all(not(test), target_os = "macos"))]
fn restore_from_bin(_dir: &std::path::Path) -> Result<(), String> {
    Err(t!("speech-restore-finder"))
}

pub async fn synth(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    super::synthesis::enqueue(&paths(&st), &st.jobs, pid, body).await
}

/// GET /projects/{pid}/queue — что ждёт своей очереди озвучки.
pub async fn queue(AxPath(pid): AxPath<String>) -> Json<Value> {
    Json(json!({ "queue": speech_jobs::queue_of(&pid) }))
}

/// GET /projects/{pid}/google — Gemini проекта: идущая пачка, итог последней задачи и история пачек.
pub async fn google_report(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    if let Err(error) = AppState::check_import(&st.workspace, &pid) {
        return AppState::import_error(error);
    }
    Json(crate::app::google::report(&st.workspace.join(&pid))).into_response()
}

/// DELETE /projects/{pid}/queue[/{n}] — убрать запрос из очереди или очистить её.
pub async fn queue_remove(AxPath((pid, n)): AxPath<(String, u64)>) -> Json<Value> {
    Json(json!({ "removed": speech_jobs::unqueue(&pid, Some(n)) }))
}

pub async fn queue_clear(AxPath(pid): AxPath<String>) -> Json<Value> {
    Json(json!({ "removed": speech_jobs::unqueue(&pid, None) }))
}

/// GET /history[?pid=] — все дубли (проекта или всех проектов) с параметрами, временем и скоростью: новые сверху.
pub async fn history(State(st): State<AppState>, Query(query): Query<Vec<(String, String)>>) -> Response {
    let ws = st.workspace.clone();
    let only = query.iter().rev().find(|(k, _)| k == "pid").map(|(_, v)| v.clone());
    let scope = match Scope::parse(&query, if only.is_some() { Scope::All } else { Scope::Library }) {
        Ok(scope) => scope,
        Err(error) => return error,
    };
    let rows = joined(
        tokio::task::spawn_blocking(move || {
            let mut rows: Vec<Value> = Vec::new();
            let dirs: Vec<String> = match &only {
                Some(pid) => vec![pid.clone()],
                None => std::fs::read_dir(&ws).map(|rd| rd.flatten().filter_map(|e| e.file_name().to_str().map(str::to_string)).filter(|n| sp::is_pid(n)).collect()).unwrap_or_default(),
            };
            for pid in dirs {
                if !sp::is_pid(&pid) {
                    continue;
                }
                match AppState::check_import(&ws, &pid) {
                    Err(error) if only.is_none() && error == AppState::IMPORT_PENDING => continue,
                    Err(error) => return Err(error),
                    Ok(()) => {}
                }
                let snapshot = read_snapshot(&ws, &pid, |value, _| {
                    if value["kind"] != sp::KIND || !scope.includes(archive::card(&ws, &pid).is_some()) {
                        return Ok(None);
                    }
                    let mut project: SpeechProject = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    crate::speech::attach_dictionary(&ws, &pid, &mut project)?;
                    Ok(Some(project))
                });
                let Ok(Some(project)) = snapshot else { continue };
                for b in project.blocks() {
                    for t in &b.takes {
                        rows.push(json!({
                            "pid": pid, "project": project.name, "block": b.id, "speaker": b.speaker,
                            "text": sp::visible_snippet(if t.text.is_empty() { &b.text } else { &t.text }),
                            "n": t.n, "file": t.file, "created": t.created, "duration": t.duration, "synth_secs": t.synth_secs,
                            "rtf": if t.duration > 0.0 { t.synth_secs / t.duration } else { 0.0 }, "first_ms": t.first_ms,
                            "seed": t.seed, "temperature": t.temperature, "top_k": t.top_k, "top_p": t.top_p, "max_tokens": t.max_tokens,
                            "voice": t.voice, "engine": t.engine, "source": t.source, "wer": t.qc.as_ref().map(|c| c.wer), "active": b.active == Some(t.n),
                        }));
                    }
                }
            }
            rows.sort_by(|a, b| b["created"].as_u64().cmp(&a["created"].as_u64()));
            Ok(rows)
        })
        .await,
    );
    match rows {
        Ok(Ok(rows)) => Json(json!({ "takes": rows })).into_response(),
        Ok(Err(error)) => AppState::import_error(error),
        Err(r) => r,
    }
}

/// Карточка проекта в списке: словарь лежит отдельным файлом, но готовность блоков считается по нему.
#[cfg(test)]
mod summary_tests {
    use super::*;
    use crate::text::pron_dict::Entry;

    #[tokio::test]
    async fn reopened_match_checks_audio_even_with_warm_keys() {
        use crate::audio::wavio::write_mono_f32;
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let p = paths(&state);
        let pid = sp::new_id();
        let mut book = sp::from_lines("Book", "Other line.\nHello there.\nNext line.", "Reader");
        book.settings.engine = crate::engines::models::DRAMA_TTS.into();
        book.settings.lang = "en".into();
        let dir = speech_jobs::takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        let blocks = &mut book.chapters[0].blocks;
        for (i, b) in blocks.iter_mut().enumerate() {
            let file = format!("line-{i}.wav");
            write_mono_f32(&dir.join(&file), &[0.1; 24000], 24000).unwrap();
            b.active = Some(1);
            b.takes.push(sp::Take {
                n: 1, bytes: dir.join(&file).metadata().unwrap().len(), file, duration: 1.0,
                text: b.text.clone(), spoken_text: Some(b.text.clone()), ..Default::default()
            });
        }
        let other = blocks[0].id.clone();
        let source = blocks[1].id.clone();
        let target = blocks[2].id.clone();
        blocks[2].match_previous = Some(sp::Alignment { target: target.clone(), source, baseline_wpm: None });
        let wav = dir.join("line-1.wav");
        blocks[2].takes[0].matched_audio = crate::setup::sha256_file(&wav, &|| false).unwrap();
        blocks[2].pinned = Some(1);
        blocks[2].review = "approved".into();
        blocks[2].approved_take = Some(1);
        let keys = speech_jobs::keys_checked(&p, &book).unwrap();
        for b in &mut book.chapters[0].blocks {
            b.takes[0].key = keys[&b.id].clone();
        }
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        for (change, expected, ready) in [(0, "ready", 3), (1, "ready", 3), (2, "stale", 2), (3, "stale", 2)] {
            if change == 2 {
                write_mono_f32(&wav, &[0.2; 24000], 24000).unwrap();
                assert_eq!(wav.metadata().unwrap().len(), book.chapters[0].blocks[1].takes[0].bytes);
            } else if change == 3 {
                std::fs::remove_file(&wav).unwrap();
            }
            let response = get(State(state.clone()), AxPath(pid.clone())).await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let view: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(view["status"][&other]["state"], "ready");
            assert_eq!(view["status"][&target]["state"], expected);
            assert_eq!(view["status"][&target]["key"], keys[&target]);
            assert_eq!(summary(&p, &pid, Scope::Library).unwrap().unwrap()["ready"], ready);
            let loaded = crate::speech::load(&p.workspace, &pid).unwrap();
            assert_eq!(loaded.chapters[0].blocks[2].pinned, Some(1));
            assert!(sp::active_approved(&loaded.chapters[0].blocks[2]));
            let problems = speech_jobs::export_check(&p, &pid, &loaded);
            if expected == "ready" {
                assert!(problems.is_empty(), "{problems:?}");
            } else {
                assert!(problems.contains(&json!({"block": target, "state": "stale"})), "{problems:?}");
            }
        }
    }

    #[tokio::test]
    async fn card_and_window_match_quality_and_export_with_both_dictionaries() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(&AppState::new(root.path()));
        let pid = sp::new_id();
        let mut project = sp::from_lines("Book", "Hello.\n(тихо)\nLocal\nGlobal\nHidden", "N");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.settings.timeline = true;
        project.chapters[0].blocks[4].hidden = true;
        for (i, b) in project.chapters[0].blocks.iter_mut().enumerate() {
            b.start = Some(i as f64);
            b.end = Some(i as f64 + 1.0);
        }
        let rule = |word: &str| Entry { id: word.into(), find: word.into(), say: "(whispering)".into(), ..Default::default() };
        project.dictionary.push(rule("Local"));
        crate::text::pron_dict::save_global(&p.repo_root, &[rule("Global")]).unwrap();
        let keys = speech_jobs::keys_checked(&p, &project).unwrap();
        let b = &mut project.chapters[0].blocks[0];
        let id = b.id.clone();
        b.active = Some(1);
        b.takes.push(sp::Take {
            n: 1, file: "one.wav".into(), key: keys[&id].clone(), duration: 1.0, text: b.text.clone(),
            spoken_text: Some("Hello.".into()), spoken_lang: Some("en".into()), ..Default::default()
        });
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let dir = speech_jobs::takes_dir(&p, &pid);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("one.wav"), b"audio").unwrap();
        let loaded = crate::speech::load(&p.workspace, &pid).unwrap();
        let card = summary(&p, &pid, Scope::Library).unwrap().unwrap();
        let window = shown(&p, &pid, &loaded);
        let qc = speech_jobs::quality(&p, &loaded);
        assert_eq!(window["dictionary"], json!([]));
        assert_eq!(window["status"][&id]["state"], "ready");
        assert!(window["status"][&id]["fit"].is_string());
        for b in loaded.blocks().skip(1) {
            assert_eq!(window["status"][&b.id], json!({"state":"skipped","key":keys[&b.id]}));
        }
        assert_eq!(card["blocks"], 1);
        assert_eq!(card["ready"], 1);
        assert_eq!(qc["total"], card["blocks"]);
        assert_eq!(qc["ready"], card["ready"]);
        assert_eq!(qc["unchecked"], json!([id]));
        assert_eq!(speech_jobs::timeline_for(&p, &pid, &loaded).unwrap().len(), 1);
        assert!(speech_jobs::export_check(&p, &pid, &loaded).is_empty());
        assert_eq!(crate::speech::load(&p.workspace, &pid).unwrap(), loaded);

        let path = crate::text::pron_dict::global_path(&p.repo_root);
        std::fs::write(&path, "{").unwrap();
        let broken = summary(&p, &pid, Scope::Library).unwrap().unwrap();
        assert_eq!(broken["name"], "Book");
        assert_eq!(broken["ready"], 0);
        assert!(broken["blocks"].as_u64().unwrap() > 0);
        assert!(broken["dictionary_error"].as_str().unwrap().contains(&path.display().to_string()));
        assert_eq!(shown(&p, &pid, &loaded)["dictionary_error"], broken["dictionary_error"]);
    }

    #[tokio::test]
    async fn a_listening_save_between_document_and_metadata_invalidates_the_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "changing";
        let mut recording = crate::listening::ListenProject::new("Before", "source.wav", "recording");
        crate::listening::save(ws, pid, &recording).unwrap();
        let path = crate::speech::project_path(ws, pid);
        let original = path.metadata().unwrap().len();
        recording.name = "A different recording name".into();
        let result = read_snapshot(ws, pid, |value, metadata| {
            assert_eq!(value["name"], "Before");
            std::thread::scope(|scope| {
                scope.spawn(|| crate::listening::save(ws, pid, &recording)).join().unwrap().unwrap();
            });
            assert_ne!(path.metadata().unwrap().len(), original);
            assert_eq!(metadata.len(), original);
            Ok(Some(value))
        });
        assert!(result.unwrap_err().starts_with(PROJECT_CHANGED));
        let current = read_snapshot(ws, pid, |value, metadata| {
            assert_eq!(metadata.len(), path.metadata().unwrap().len());
            Ok(Some(value))
        }).unwrap().unwrap();
        assert_eq!(current["name"], recording.name);
    }

    #[tokio::test]
    async fn a_project_card_counts_ready_blocks_by_the_side_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = paths(&state);
        let mut project = sp::from_text("P", "Замок стоял.", "Narrator");
        project.settings.lang = "ru".into();
        let block = project.chapters[0].blocks[0].clone();
        project.dictionary = vec![Entry { id: "e1".into(), find: "замок".into(), say: "з+амок".into(), ..Default::default() }];
        let key = speech_jobs::keys(&p, &project)[&block.id].clone();
        let mut thin = project.clone();
        thin.dictionary.clear();
        assert_ne!(speech_jobs::keys(&p, &thin)[&block.id], key, "правило меняет ключ дубля");
        project.chapters[0].blocks[0].active = Some(1);
        project.chapters[0].blocks[0].takes.push(sp::Take { n: 1, file: "take.flac".into(), duration: 1.0, created: 1, key, ..Default::default() });
        let pid = "card1";
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        let card = summary(&p, pid, Scope::Library).unwrap().unwrap();
        assert_eq!((card["blocks"].clone(), card["ready"].clone()), (json!(1), json!(1)));
    }

    /// The whole-project save takes the same read-modify-write lock as the dictionary save: an autosave that read the
    /// project before a dictionary PUT must not write its old dictionary back after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_project_save_waits_for_the_shared_project_lock() {
        use axum::body::Body;
        use axum::http::{header, Request};
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = state.workspace.clone();
        let pid = "lock1";
        let project = sp::from_text("P", "Hello", "Narrator");
        crate::speech::save(&ws, pid, &project).unwrap();
        let body = serde_json::to_value(&project).unwrap();
        let app = crate::build_router(state);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        // держим замок правки, как это делает словарный PUT или фоновая задача
        let holder = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, pid, |_project| {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let request = Request::builder()
            .method("PUT")
            .uri(format!("/projects/{pid}"))
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let mut call = tokio::spawn(async move { app.oneshot(request).await.unwrap() });
        let early = tokio::time::timeout(std::time::Duration::from_millis(150), &mut call).await;
        assert!(early.is_err(), "the whole-project PUT waits for the project's read-modify-write lock");
        go_tx.send(()).unwrap();
        let response = call.await.unwrap();
        holder.join().unwrap();
        assert!(response.status().is_success());
        assert_eq!(crate::speech::load(&ws, pid).unwrap().name, "P");
    }

    /// An unreadable dictionary keeps the project in the list: the ready count may be off, but the card names the reason.
    #[tokio::test]
    async fn a_broken_dictionary_keeps_the_card_and_names_the_error() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let p = paths(&state);
        let project = sp::from_text("P", "Замок стоял.", "Narrator");
        let pid = "card2";
        crate::speech::save(&p.workspace, pid, &project).unwrap();
        std::fs::write(p.workspace.join(pid).join("dictionary.json"), b"{ not a dictionary").unwrap();
        let card = summary(&p, pid, Scope::Library).unwrap().expect("the project stays in the list");
        assert_eq!((card["blocks"].clone(), card["name"].clone()), (json!(1), json!("P")));
        let error = card["dictionary_error"].as_str().expect("the card names the unreadable dictionary");
        assert!(error.contains("dictionary.json"), "{error}");
    }
}

/// POST /projects/{pid}/dictionary/try {phrase, rule, voice?} — правило словаря на слух: фраза как написана и с этим
/// правилом, движком проекта; задача озвучки отвечает файлами и тем, что движок прочтёт.
pub async fn try_rule(State(st): State<AppState>, AxPath(pid): AxPath<String>, Json(body): Json<Value>) -> Response {
    if let Err(e) = crate::speech::load(&st.workspace, &pid) {
        return refuse(StatusCode::NOT_FOUND, "no_project", e);
    }
    let phrase = body.get("phrase").and_then(Value::as_str).unwrap_or_default().to_string();
    let rule: crate::text::pron_dict::Entry = match body.get("rule").cloned().map(serde_json::from_value::<crate::text::pron_dict::Entry>) {
        Some(Ok(rule)) if !rule.find.trim().is_empty() => rule,
        Some(Ok(_)) => return refuse(StatusCode::BAD_REQUEST, "bad_rule", "the rule finds nothing: find is empty"),
        Some(Err(e)) => return refuse(StatusCode::BAD_REQUEST, "bad_rule", e.to_string()),
        None => return refuse(StatusCode::BAD_REQUEST, "bad_rule", "rule is required"),
    };
    let voice = body.get("voice").and_then(Value::as_str).map(str::to_string);
    let p = paths(&st);
    let pid2 = pid.clone();
    let job: jobs::JobFn = Box::new(move |progress: jobs::ProgressFn| {
        let cb = |ev: Value| progress(ev);
        speech_jobs::try_rule(&p, &pid2, &phrase, rule, voice, &cb)
    });
    match st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), job).await {
        Ok(job_id) => Json(json!({ "job_id": job_id })).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

/// GET /projects/{pid}/tries/{file} — звук проверки правила на слух.
pub async fn try_file(State(st): State<AppState>, AxPath((pid, file)): AxPath<(String, String)>, req: axum::http::Request<axum::body::Body>) -> Response {
    if !sp::is_pid(&pid) || !safe_file(&file) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", file);
    }
    if let Err(error) = AppState::check_import(&st.workspace, &pid) {
        return AppState::import_error(error);
    }
    let path = st.workspace.join(&pid).join("tries").join(&file);
    if !path.is_file() {
        return refuse(StatusCode::NOT_FOUND, "no_file", file);
    }
    crate::app::serve_file_range(&path, req, None).await
}

/// GET /engines — капабилити-манифест движков: окно строит из него контролы.
pub async fn engines(State(st): State<AppState>) -> Result<Json<Value>, Response> {
    joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        let (engines, modes) = crate::engines::window_snapshot(&st.repo_root, &st.models_root);
        let mut body = json!({ "engines": engines });
        for (index, engine) in engines.iter().enumerate() {
            if engine.id == crate::engines::qwen_tts::ENGINE {
                body["engines"][index]["voice_modes"] = json!(modes);
            }
        }
        Json(body)
    })).await)
}

pub async fn tags(Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("engine").map(String::as_str).unwrap_or("higgs");
    let Some(engine) = crate::engines::get(id) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_engine", t!("speech-engine-unknown", engine = id.to_string()));
    };
    let cats: Vec<Value> = engine.tags.iter().map(|(c, values)| json!({ "category": c, "values": values })).collect();
    Json(json!({ "engine": engine.id, "format": engine.tag_format, "direction": engine.direction, "direction_presets_only": engine.direction_presets_only, "sentence_tags": engine.sentence_tags, "glued_tags": engine.glued_tags, "categories": cats })).into_response()
}

#[derive(serde::Deserialize)]
pub struct StressReq {
    text: String,
    #[serde(default)]
    lang: String,
}

/// POST /text/stress — ударения и «ё» русского текста (RUAccent): текст с `+` и пословный разбор для подсветки
/// спорных омографов и «ё». Ручные `+` остаются как были.
pub async fn stress(State(st): State<AppState>, Json(req): Json<StressReq>) -> Response {
    if !crate::engines::stress::is_russian(&req.text, &req.lang) {
        return Json(json!({ "text": req.text, "words": [], "russian": false })).into_response();
    }
    if !crate::engines::stress::installed(&st.repo_root) {
        return refuse(StatusCode::CONFLICT, "stress-model-missing", t!("stress-model-missing"));
    }
    let models_root = st.models_root.clone();
    let done = joined(tokio::task::spawn_blocking(move || crate::engines::stress::shared(&models_root).and_then(|s| s.annotate(&req.text))).await);
    match done {
        Ok(Ok(r)) => Json(json!({ "text": r.text, "words": r.words, "russian": true })).into_response(),
        Ok(Err(e)) if e.starts_with("install ruaccent2-") => refuse(StatusCode::CONFLICT, "stress-model-missing", e),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "stress-failed", t!("stress-failed", detail = e)),
        Err(resp) => resp,
    }
}

#[derive(serde::Deserialize)]
pub struct DirectSpeechReq {
    text: String,
}

/// POST /text/direct-speech — a paragraph's direct speech apart from the author's words, in order; a text of several
/// paragraphs is cut paragraph by paragraph.
pub async fn direct_speech(Json(req): Json<DirectSpeechReq>) -> Response {
    let parts: Vec<Value> = req
        .text
        .split("\n\n")
        .flat_map(|p| crate::text::direct_speech::split(&p.split_whitespace().collect::<Vec<_>>().join(" ")))
        .map(|(speech, text)| json!({ "speech": speech, "text": text }))
        .collect();
    Json(json!({ "parts": parts, "speaker": t!("speech-lines") })).into_response()
}

/// POST /projects/{pid}/package {audio} — файл проекта для переноса в папку экспорта проекта.
pub async fn package(State(st): State<AppState>, AxPath(pid): AxPath<String>, headers: axum::http::HeaderMap, Json(body): Json<Value>) -> Response {
    if !sp::is_pid(&pid) {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", pid);
    }
    if body.get("personal").is_some() {
        return crate::speech::package::personal::handle(st, pid, headers, body).await;
    }
    let p = paths(&st);
    let agent = crate::app::agent::by_agent(&headers);
    let audio = match body.get("audio") {
        _ if agent => false,
        Some(Value::Bool(value)) => *value,
        None if body.is_object() => false,
        _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "audio"),
    };
    let values = headers.get_all("x-project-rev");
    let mut revisions = values.iter();
    let revision = match revisions.next() {
        _ if agent => None,
        None => None,
        Some(value) => match value.to_str().ok().and_then(|s| s.parse::<u64>().ok()) {
            Some(rev) if revisions.next().is_none() => Some(rev),
            _ => return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision"),
        },
    };
    match joined(tokio::task::spawn_blocking(move || {
        if agent {
            crate::speech::package::pack_for_agent(&p, &pid)
        } else {
            crate::speech::package::sharing::pack(&p, &pid, audio, revision)
        }
    }).await) {
        Ok(Ok((file, bytes))) if agent => Json(json!({ "file": file, "bytes": bytes, "with_audio": false, "voices": [] })).into_response(),
        Ok(Err(_)) if agent => refuse(StatusCode::BAD_REQUEST, "speechproj-failed", "cannot create a safe agent copy of this project"),
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "revision"),
        Ok(Ok((file, bytes))) => Json(json!({ "file": file, "bytes": bytes })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "speechproj-failed", e),
        Err(r) => r,
    }
}

/// POST /speechproj/import (multipart `file`) — новый проект из файла переноса; голоса — в библиотеку.
pub async fn import_package(State(st): State<AppState>, request: axum::extract::Request) -> Response {
    #[cfg(test)]
    let probe = request.extensions().get::<package_upload::Probe>().cloned();
    let file = match package_upload::receive(request).await {
        Ok(file) => file,
        Err(response) => return response,
    };
    let p = paths(&st);
    // From this handoff the blocking importer owns the file and may commit even if the client leaves.
    match joined(tokio::task::spawn_blocking(crate::app::carry(move || {
        #[cfg(test)]
        if let Some(probe) = &probe {
            probe.preparing(&file);
        }
        let result = crate::speech::package::unpack_reader(&p, file);
        #[cfg(test)]
        if let (Some(probe), Ok(_)) = (&probe, &result) {
            probe.published();
        }
        result
    })).await) {
        Ok(Ok((pid, voices))) => Json(json!({ "project_id": pid, "voices_added": voices })).into_response(),
        Ok(Err(e)) => refuse(StatusCode::BAD_REQUEST, "speechproj-refused", e),
        Err(r) => r,
    }
}

#[cfg(test)]
impl AppState {
    pub(crate) fn interrupt_test_import(&self, pid: &str, point: &'static str, document: Value) {
        use crate::voices::checked_zip::{inject_failure, private_stage};
        use std::fs;
        let mut p = paths(self);
        p.voices_dir = p.workspace.parent().unwrap().join("testLibrary");
        fs::create_dir_all(&p.workspace).unwrap();
        let stage = private_stage(Some(&p.workspace)).unwrap();
        fs::create_dir(stage.path().join(pid)).unwrap();
        inject_failure(point);
        let error = crate::speech::archive_import::coordinate(&p, pid, stage, None, |private| {
            let dir = private.workspace.join(pid);
            fs::write(dir.join("project.json"), document.to_string()).unwrap();
            fs::write(dir.join("source.wav"), b"private audio").unwrap();
            for folder in ["takes", "media", "exports"] {
                fs::create_dir(dir.join(folder)).unwrap();
                fs::write(dir.join(folder).join("clip.wav"), b"private audio").unwrap();
            }
            Ok(())
        }).unwrap_err();
        assert!(error.contains(point), "{error}");
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request};
    use axum::Router;
    use tower::ServiceExt;

    fn request(method: &str, uri: &str, body: Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:8797")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn direct(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn engines_reports_qwen_voice_modes_without_changing_the_manifest() {
        use crate::engines::qwen_tts as qwen;
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new(root.path());
        for (presets, library) in [(false, false), (true, false), (false, true), (true, true)] {
            state.models_root = root.path().join(format!("qwen-{presets}-{library}"));
            let models = &state.models_root;
            let dir = qwen::dir(models);
            fs::create_dir_all(&dir).unwrap();
            let (quant, custom, base) = qwen::QUANTS[1];
            fs::write(models.join("active.json"), json!({
                "tts_backend": "cpu", "qwen_tts_quant": quant
            }).to_string()).unwrap();
            // Neither the other quantisation nor CustomVoice without its native library counts.
            for name in [qwen::QUANTS[0].1, qwen::QUANTS[0].2, custom, qwen::CODEC] {
                fs::File::create(dir.join(name)).unwrap();
            }
            if presets {
                fs::File::create(dir.join(qwen::LIBRARY)).unwrap();
            }
            if library {
                fs::File::create(dir.join(base)).unwrap();
            }
            let app = crate::build_router(state.clone());
            let (status, body) = send(&app, request("GET", "/engines", Value::Null)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let rows = body["engines"].as_array().unwrap();
            let manifest = crate::engines::all();
            assert_eq!(rows.len(), manifest.len());
            let mut found = false;
            for (row, engine) in rows.iter().zip(manifest) {
                assert_eq!(row["id"], engine.id);
                if engine.id == qwen::ENGINE {
                    found = true;
                    assert_eq!(row["voice_modes"], json!({"presets": presets, "library": library}));
                    assert_eq!(row["unavailable"].is_null(), presets || library);
                    assert_eq!(row["presets"].as_array().unwrap().len(), 9);
                } else {
                    assert!(row.get("voice_modes").is_none(), "{}", engine.id);
                }
                assert_eq!(row["presets"], json!(engine.presets));
                assert_eq!(row["clone"], engine.clone);
                assert_eq!(row["needs_voice"], engine.needs_voice);
            }
            assert!(found);
        }
    }

    #[tokio::test]
    async fn import_decision_controls_editor_routes_media_and_history() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let app = crate::build_router(state.clone());
        let mut book = sp::from_text("private title", "private text", "Narrator");
        book.chapters[0].blocks[0].takes.push(sp::Take { n: 1, file: "clip.wav".into(), ..Default::default() });
        state.interrupt_test_import("book", "project-dir", json!(book));
        let dir = state.workspace.join("book");
        let before = std::fs::read(dir.join("project.json")).unwrap();
        for (method, uri) in [
            ("GET", "/projects/book"), ("GET", "/listen/book"), ("GET", "/listen/book/audio"),
            ("GET", "/projects/%62ook/takes/clip.wav"), ("GET", "/projects/book/media/clip.wav"),
            ("GET", "/projects/book/takes/clip.wav/peaks"), ("GET", "/projects/book/media/clip.wav/peaks"),
            ("GET", "/history?pid=book"), ("PUT", "/projects/book"), ("PUT", "/listen/book"),
            ("DELETE", "/projects/book"), ("POST", "/projects/book/restore"),
        ] {
            for request in [request(method, uri, json!({})), window_request(method, uri, "one", json!({}))] {
                let (status, body) = send(&app, request).await;
                assert_eq!(status, StatusCode::CONFLICT, "{uri}: {body}");
                assert_eq!(body["error"], "import_pending");
                assert!(!body.to_string().contains("private"));
            }
        }
        for uri in ["/projects/book/exports", "/projects/book/exports/clip.wav"] {
            for request in [request("GET", uri, Value::Null), window_request("GET", uri, "one", Value::Null)] {
                let (status, body) = send(&app, request).await;
                assert_eq!(status, StatusCode::LOCKED, "{uri}: {body}");
                assert_eq!(body["error"], "import_pending");
                assert!(!body.to_string().contains("private"));
            }
        }
        for (uri, field) in [("/projects", "projects"), ("/history", "takes"), ("/renders", "renders")] {
            let (status, body) = send(&app, request("GET", uri, Value::Null)).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body[field], json!([]));
            assert!(body.get("errors").is_none());
            assert!(!body.to_string().contains("private"));
        }
        assert_eq!(std::fs::read(dir.join("project.json")).unwrap(), before);
        assert_eq!(std::fs::read(dir.join(".project.rev")).unwrap(), b"1");
        assert!(!state.workspace.join(".book.deleted").exists());
        assert_eq!(send(&app, request("GET", "/projects/missing", Value::Null)).await.0, StatusCode::NOT_FOUND);

        let claims = state.workspace.join(".archive-claims");
        let receipt = std::fs::read_dir(&claims).unwrap().next().unwrap().unwrap().path();
        std::fs::rename(&receipt, receipt.with_extension("committed")).unwrap();
        for uri in ["/projects/book", "/projects", "/renders", "/history?pid=book"] {
            let (status, body) = send(&app, request("GET", uri, Value::Null)).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert!(body.to_string().contains("private title"), "{uri}: {body}");
        }
        std::fs::write(receipt.with_extension("committed"), b"broken").unwrap();
        for uri in ["/projects/book", "/listen/book/audio", "/history?pid=book", "/renders"] {
            let (status, body) = send(&app, request("GET", uri, Value::Null)).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
            assert!(!body.to_string().contains("private"));
        }
    }

    fn move_to_bin(dir: &Path) -> Result<(), String> {
        std::fs::rename(dir, dir.with_extension("bin")).map_err(|e| e.to_string())
    }

    fn return_from_bin(dir: &Path) -> Result<(), String> {
        std::fs::rename(dir.with_extension("bin"), dir).map_err(|e| e.to_string())
    }

    impl AppState {
        pub(crate) fn router_with_test_bin(self) -> Router {
            crate::build_router(self).layer(axum::Extension(TestBin {
                delete: move_to_bin, restore: return_from_bin,
            }))
        }
    }

    fn window_request(method: &str, path: &str, window: &str, body: Value) -> Request<Body> {
        let mut req = request(method, path, body);
        req.headers_mut().insert("x-speech-window", window.parse().unwrap());
        req
    }

    fn recorded_book(pid: &str, text: &str) -> (SpeechProject, Value) {
        let hash = crate::performance::types::digest(text);
        let mut doc: Value = serde_json::from_str(include_str!("../../../../contracts/performance-v1/example.json")).unwrap();
        doc.as_object_mut().unwrap().remove("scenes");
        let plan = &mut doc["plans"][0];
        plan["snapshot"]["projectId"] = json!(pid);
        for field in ["original", "selected"] {
            plan["snapshot"]["reading"][field]["digest"] = json!(hash);
        }
        plan["snapshot"]["reading"]["preparedDigest"] = json!(hash);
        for stage in ["sn", "nu", "ue"] {
            let map = &mut plan["rangeMap"][stage];
            map["srcHash"] = json!(hash);
            map["dstHash"] = json!(hash);
            for side in ["src", "dst"] {
                map["steps"][0][side] = json!([0, text.chars().count()]);
            }
        }
        doc["samples"][0]["reading"]["digest"] = json!(hash);
        doc["bindings"][0]["focus"] = json!([]);
        doc["bindings"][0]["reading"] = doc["plans"][0]["snapshot"]["reading"].clone();
        let book: SpeechProject = serde_json::from_value(json!({
            "kind":"speech", "performance":doc, "reading_revisions":{"b17@1":text},
            "chapters":[{"id":"chapter-1","blocks":[
                {"id":"b17","speaker":"A","text":text,"active":1,"pinned":1,"review":"fix",
                 "takes":[{"n":1,"file":"one.wav","source":"managed","text":text,"duration":1.0}]},
                {"id":"b18","speaker":"A","text":text,"active":1,
                 "takes":[{"n":1,"file":"two.wav","text":text,"duration":1.0}]}
            ]}]
        })).unwrap();
        (book, doc)
    }

    #[tokio::test]
    async fn unlink_is_exact_revocable_and_preserves_recording_across_restart() {
        use std::fs;
        use uuid::Uuid;
        if !crate::mcp::isolated_test("speech::api::route_tests::unlink_is_exact_revocable_and_preserves_recording_across_restart") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        fs::write(ws.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let pid = "book";
        let dir = ws.join(pid);
        let (book, doc) = recorded_book(pid, "Снова та же фраза.");
        crate::speech::save(&ws, pid, &book).unwrap();
        fs::create_dir_all(dir.join("takes")).unwrap();
        let wav = dir.join("takes/one.wav");
        fs::write(&wav, b"RIFF-recorded").unwrap();
        let file = dir.join("project.json");
        let before = fs::read(&file).unwrap();
        let api = crate::build_router(state);
        let mut events = crate::app::subscribe_project_events();
        let open = || async {
            let req = AppState::author_performance_request(8797, pid, "edit", None, None, false).unwrap();
            let response = api.clone().oneshot(req).await.unwrap();
            response.headers()["x-acting-nonce"].to_str().unwrap().to_owned()
        };
        let close = |nonce: &str| AppState::author_performance_request(8797, pid, "edit", Some(nonce), None, true).unwrap();
        let action = || json!({
            "request_id":Uuid::new_v4().to_string(), "expected_revision":1, "take":1,
            "plan_id":"plan-1", "recipe_hash":doc["takes"][0]["recipeHash"], "confirmed":true
        });
        let post = |token: &str, block: &str, body: Value| {
            let mut req = AppState::author_performance_request(8797, pid, "edit", Some(token), None, false).unwrap();
            *req.uri_mut() = format!("/projects/book/blocks/{block}/performance/unlink").parse().unwrap();
            *req.method_mut() = axum::http::Method::POST;
            req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
            *req.body_mut() = Body::from(body.to_string());
            req
        };
        let (other, _) = recorded_book("race", "Снова та же фраза.");
        crate::speech::save(&ws, "race", &other).unwrap();
        let edit_request = AppState::author_performance_request(8797, "race", "edit", None, None, false).unwrap();
        let response = api.clone().oneshot(edit_request).await.unwrap();
        let token = response.headers()["x-acting-nonce"].to_str().unwrap();
        let mut late = post(token, "b17", action());
        *late.uri_mut() = "/projects/race/blocks/b17/performance/unlink".parse().unwrap();
        let boundary = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        late.extensions_mut().insert(boundary.clone());
        let racing = tokio::spawn(api.clone().oneshot(late));
        boundary.wait().await;
        crate::speech::edit(&ws, "race", |project| {
            let block = &mut project.chapters[0].blocks[0];
            let mut replacement = block.takes[0].clone();
            replacement.n = 2;
            replacement.file = "replacement.wav".into();
            replacement.source.clear();
            block.takes.push(replacement);
            block.active = Some(2);
            block.pinned = None;
        }).unwrap();
        boundary.wait().await;
        assert_eq!(direct(racing.await.unwrap().unwrap()).await.1["error"], PROJECT_CHANGED);
        let raced = crate::speech::load(&ws, "race").unwrap();
        assert_eq!(raced.chapters[0].blocks[0].active, Some(2));
        assert_eq!(raced.managed_takes()[0]["managed"], true);

        let old = open().await;
        let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let mut pending = post(&old, "b17", action());
        pending.extensions_mut().insert(gate.clone());
        let task = tokio::spawn(api.clone().oneshot(pending));
        gate.wait().await;
        assert_eq!(api.clone().oneshot(close(&old)).await.unwrap().status(), StatusCode::NO_CONTENT);
        gate.wait().await;
        assert_eq!(task.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
        let nonce = open().await;
        let submit = |body| post(&nonce, "b17", body);
        for (key, value, expected) in [
            ("confirmed", json!(false), 400), ("nonce", json!("private"), 400),
            ("expected_revision", json!(1u64 << 53), 400), ("take", json!(0), 400),
            ("take", json!(2), 404), ("plan_id", json!("other"), 409),
            ("recipe_hash", json!("a".repeat(64)), 409), ("expected_revision", json!(0), 409),
        ] {
            let mut body = action();
            body[key] = value;
            let (status, reply) = send(&api, submit(body)).await;
            assert_eq!(status.as_u16(), expected, "{key}: {reply}");
            assert!(!reply.to_string().contains(&nonce));
        }
        assert_eq!(send(&api, post(&nonce, "b18", action())).await.1["error"], "managed_take_changed");
        let get = || request("GET", "/projects/book", Value::Null);
        let put = |revision, mut body: Value| {
            body["chapters"][0]["blocks"][0]["takes"][0]["cut"] = json!([0.1,0.9]);
            window_request("PUT", &format!("/projects/book?rev={revision}"), "main", body)
        };
        assert_eq!(send(&api, put(1, send(&api, get()).await.1)).await.0, StatusCode::BAD_REQUEST);
        fs::create_dir(dir.join("project.json.tmp")).unwrap();
        assert_eq!(send(&api, submit(action())).await.0, StatusCode::SERVICE_UNAVAILABLE);
        fs::remove_dir(dir.join("project.json.tmp")).unwrap();
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(fs::read(&wav).unwrap(), b"RIFF-recorded");
        assert!(changes(&mut events, pid).is_empty());
        let exact = action();
        for _ in 0..2 {
            let (status, result) = send(&api, submit(exact.clone())).await;
            assert_eq!(status, StatusCode::OK, "{result}");
            assert_eq!(result, json!({"unlinked":true,"block_id":"b17","take":1}));
        }
        assert_eq!(send(&api, post(&nonce, "b18", exact.clone())).await.1["error"], "managed_take_changed");
        assert_eq!(send(&api, submit(action())).await.1["error"], PROJECT_CHANGED);
        assert_eq!(project_revision_at(&dir).unwrap(), 2);
        assert_eq!(changes(&mut events, pid).len(), 1);
        assert_eq!(api.clone().oneshot(close(&nonce)).await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(send(&api, submit(exact.clone())).await.0, StatusCode::FORBIDDEN);
        let fresh = open().await;
        assert_eq!(send(&api, post(&fresh, "b17", exact)).await.0, StatusCode::FORBIDDEN);
        let restarted = AppState::new(root.path());
        let saved = crate::speech::load(&restarted.workspace, pid).unwrap();
        assert_eq!(saved.acting_history("b17", 1).unwrap().1, book.acting_history("b17", 1).unwrap().1);
        assert_eq!(saved.reading_revisions, book.reading_revisions);
        assert_eq!(saved.chapters[0].blocks[0].active, Some(1));
        assert_eq!(saved.chapters[0].blocks[0].pinned, Some(1));
        assert!(!fs::read_to_string(file).unwrap().contains(&nonce));
        let updated = send(&api, get()).await.1;
        assert_eq!(updated["_managed_takes"][0]["reason"], "unlinked");
        assert_eq!(send(&api, put(2, updated)).await.0, StatusCode::OK);
        assert_eq!(fs::read(wav).unwrap(), b"RIFF-recorded");
    }

    #[tokio::test]
    async fn editor_put_preserves_recorded_identity_and_exposes_only_the_current_binding() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let pid = sp::new_id();
        let dir = state.workspace.join(&pid);
        let route = format!("/projects/{pid}");
        let text = "Снова та же фраза.";
        let (book, doc) = recorded_book(&pid, text);
        crate::speech::save(&state.workspace, &pid, &book).unwrap();
        fs::create_dir_all(dir.join("takes")).unwrap();
        let wav = dir.join("takes/one.wav");
        fs::write(&wav, b"RIFF-recorded").unwrap();
        let app = crate::build_router(state.clone());
        let mut events = crate::app::subscribe_project_events();
        let (status, original) = send(&app, window_request("GET", &route, "one", Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{original}");
        let row = &original["_managed_takes"][0];
        assert_eq!(row["block_id"], "b17");
        assert_eq!(row["managed"], true);
        assert_eq!(row["recipe_hash"], doc["takes"][0]["recipeHash"]);
        let mut agent = request("GET", &route, Value::Null);
        agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
        let (status, projected) = send(&app, agent).await;
        assert_eq!(status, StatusCode::OK, "{projected}");
        assert!(projected.get("_managed_takes").is_none());
        let document = dir.join("project.json");
        let before = fs::read(&document).unwrap();
        let put = |rev, body| window_request("PUT", &format!("{route}?rev={rev}"), "one", body);
        for (path, value) in [
            ("/performance", Value::Null), ("/performance", json!({"schema":1})),
            ("/performance/schema", json!(2)), ("/reading_revisions", json!({})),
            ("/reading_revisions", Value::Null), ("/reading_revisions/b17@1", json!("other")),
            ("/chapters/0/blocks/0/active", Value::Null), ("/chapters/0/blocks/0/pinned", Value::Null),
            ("/chapters/0/blocks/0/review", json!("approved")), ("/chapters/0/blocks/0/id", json!("new")),
            ("/chapters/0/blocks/0/takes", json!([])), ("/chapters/0/blocks/0/takes/0/file", json!("other.wav")),
            ("/chapters/0/blocks/0/takes/0/source", json!("own")), ("/chapters/0/blocks/1/takes/0/file", json!("ONE.wav")),
        ] {
            let mut body = original.clone();
            body["_managed_takes"] = json!([]);
            *body.pointer_mut(path).unwrap() = value;
            assert_eq!(send(&app, put(1, body)).await.0, StatusCode::BAD_REQUEST, "{path}");
        }
        let mut trimmed = original.clone();
        trimmed["chapters"][0]["blocks"][0]["takes"][0]["cut"] = json!([0.1,0.9]);
        assert_eq!(send(&app, put(1, trimmed)).await.0, StatusCode::BAD_REQUEST);
        let replace = window_request("POST", &format!("{route}/text?rev=1"), "two", json!({"text":"other"}));
        assert_eq!(send(&app, replace).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(fs::read(&document).unwrap(), before);
        assert!(changes(&mut events, &pid).is_empty());
        let mut body = original.clone();
        body.as_object_mut().unwrap().remove("reading_revisions");
        body["chapters"][0]["blocks"][1]["takes"][0]["cut"] = json!([0.1,0.9]);
        let (status, mut updated) = send(&app, put(1, body)).await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["reading_revisions"]["b17@1"], text);
        assert_eq!(send(&app, put(1, original)).await.0, StatusCode::CONFLICT);
        updated.as_object_mut().unwrap().remove("performance");
        updated.as_object_mut().unwrap().remove("reading_revisions");
        updated["chapters"][0]["blocks"][0]["text"] = json!("Новая версия.");
        let response = app.clone().oneshot(put(2, updated)).await.unwrap();
        assert_eq!(response.headers()["x-project-rev"], "3");
        let (status, answer) = direct(response).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["_managed_takes"][0]["managed"], false);
        assert_eq!(answer["_managed_takes"][0]["reason"], "listen_only");
        assert_eq!(answer, send(&app, request("GET", &route, Value::Null)).await.1);
        let saved = crate::speech::load(&state.workspace, &pid).unwrap();
        assert_eq!(saved.acting_history("b17", 1).unwrap(), book.acting_history("b17", 1).unwrap());
        assert_eq!(saved.reading_revisions["b17@1"].as_bytes(), text.as_bytes());
        assert_eq!(fs::read(wav).unwrap(), b"RIFF-recorded");
        assert!(!fs::read_to_string(document).unwrap().contains("_managed_takes"));
        assert_eq!(changes(&mut events, &pid).len(), 2);
    }

    #[tokio::test]
    async fn window_role_rename_put_roundtrips_and_rejects_forged_or_agent_edits() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let pid = sp::new_id();
        let route = format!("/projects/{pid}");
        let (mut book, _) = recorded_book(&pid, "Снова та же фраза.");
        book.cast.insert("A".into(), "voice".into());
        book.cast.insert("B".into(), "other".into());
        book.cast_fx.insert("A".into(), "phone".into());
        crate::speech::save(&state.workspace, &pid, &book).unwrap();
        let app = crate::build_router(state.clone());
        let (status, original) = send(&app, window_request("GET", &route, "one", Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{original}");
        let rename = |mut body: Value, from: &str, to: &str| {
            body["performance"]["characters"][0]["speaker"] = json!(to);
            for chapter in body["chapters"].as_array_mut().unwrap() {
                for block in chapter["blocks"].as_array_mut().unwrap() {
                    if block["speaker"] == from { block["speaker"] = json!(to); }
                }
            }
            for key in ["cast", "cast_engines", "cast_params", "cast_fx", "characters"] {
                if let Some(map) = body.get_mut(key).and_then(Value::as_object_mut) {
                    if let Some(value) = map.remove(from) { map.insert(to.into(), value); }
                }
            }
            body
        };
        let put = |revision, body| window_request("PUT", &format!("{route}?rev={revision}"), "one", body);
        let renamed = rename(original.clone(), "A", "Narrator");
        for (path, value) in [
            ("/performance", Value::Null),
            ("/performance/characters/0/id", json!("forged")),
            ("/performance/characters/0/traits", json!(["forged"])),
            ("/performance/bindings/0/sample/id", json!("forged")),
            ("/performance/takes/0/recipeHash", json!("forged")),
            ("/chapters/0/blocks/1/speaker", json!("A")),
            ("/cast/Narrator", json!("different")),
        ] {
            let mut forged = renamed.clone();
            *forged.pointer_mut(path).unwrap() = value;
            let (status, body) = send(&app, put(1, forged)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        }
        let collision = rename(original.clone(), "A", "B");
        assert_eq!(send(&app, put(1, collision)).await.0, StatusCode::BAD_REQUEST);
        let mut agent = put(1, renamed.clone());
        agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
        assert_eq!(send(&app, agent).await.0, StatusCode::BAD_REQUEST);
        let (status, saved) = send(&app, put(1, renamed)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let (status, reopened) = send(&app, window_request("GET", &route, "one", Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{reopened}");
        assert_eq!(reopened["performance"]["characters"][0]["id"], original["performance"]["characters"][0]["id"]);
        assert_eq!(reopened["performance"]["characters"][0]["speaker"], "Narrator");
        assert_eq!(reopened["performance"]["bindings"], original["performance"]["bindings"]);
        assert_eq!(reopened["performance"]["takes"], original["performance"]["takes"]);
        assert_eq!(reopened["chapters"][0]["blocks"][0]["takes"], original["chapters"][0]["blocks"][0]["takes"]);
        assert_eq!(reopened["cast"]["B"], "other");
        let undo = rename(reopened, "Narrator", "A");
        let (status, restored) = send(&app, put(2, undo)).await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        assert_eq!(restored["performance"], original["performance"]);
        assert_eq!(restored["cast"], original["cast"]);
        assert_eq!(restored["chapters"][0]["blocks"][0]["takes"], original["chapters"][0]["blocks"][0]["takes"]);
    }

    fn changes(page: &mut tokio::sync::broadcast::Receiver<String>, pid: &str) -> Vec<Value> {
        let mut changes = Vec::new();
        while !page.is_empty() {
            let event: Value = serde_json::from_str(&page.try_recv().unwrap()).unwrap();
            if event["pid"] == pid {
                changes.push(event);
            }
        }
        changes
    }

    async fn listed(app: &Router) -> Vec<Value> {
        let (status, result) = send(app, request("GET", "/projects", Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert!(result.get("errors").is_none(), "{result}");
        result["projects"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn project_and_history_scope_must_be_single_and_known() {
        let root = tempfile::tempdir().unwrap();
        let app = crate::build_router(AppState::new(root.path()));
        for path in ["/projects", "/history"] {
            for query in ["scope", "scope=", "scope=other", "scope=live&scope=live", "scope=all&pid=p&%73cope=library"] {
                let (status, error) = send(&app, request("GET", &format!("{path}?{query}"), Value::Null)).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{path}?{query}: {error}");
                assert_eq!(error["error"], "bad_scope");
            }
        }
    }

    #[tokio::test]
    async fn text_and_lifecycle_check_the_exact_window_revision_before_moving_files() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let state = AppState::new(root.path());
        let dir = state.workspace.join(&pid);
        let app = crate::build_router(state).layer(axum::Extension(TestBin {
            delete: move_to_bin, restore: return_from_bin,
        }));
        let path = format!("/projects/{pid}");
        let (_, legacy) = send(&app, window_request("GET", &path, "two", Value::Null)).await;
        assert!(legacy.get("performance").is_none() && legacy.get("_managed_takes").is_none());
        let put = window_request("PUT", &format!("{path}?rev=1"), "one", legacy.clone());
        assert_eq!(send(&app, put).await.0, StatusCode::OK);
        let mut events = crate::app::subscribe_project_events();
        let before = std::fs::read(dir.join("project.json")).unwrap();
        let replace = || window_request("POST", &format!("{path}/text?rev=1"), "one", json!({"text":"late"}));
        let delete = |rev| window_request("DELETE", &format!("{path}?rev={rev}"), "one", Value::Null);
        let restore = |rev| window_request("POST", &format!("{path}/restore?rev={rev}"), "two", Value::Null);
        let late = || window_request("PUT", &format!("{path}?rev=1"), "two", legacy.clone());
        for rejected in [late(), replace(), delete(1)] {
            assert_eq!(send(&app, rejected).await.0, StatusCode::CONFLICT);
        }
        assert_eq!(std::fs::read(dir.join("project.json")).unwrap(), before);
        assert!(changes(&mut events, &pid).is_empty());
        assert_eq!(send(&app, delete(2)).await.0, StatusCode::OK);
        assert_eq!(changes(&mut events, &pid).len(), 2);
        for rejected in [late(), replace(), restore(1)] {
            assert_eq!(send(&app, rejected).await.0, StatusCode::CONFLICT);
            assert!(!dir.exists());
        }
        assert!(changes(&mut events, &pid).is_empty());
        let response = app.clone().oneshot(restore(2)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-project-rev"], "3");
        assert_eq!(std::fs::read(dir.join("project.json")).unwrap(), before);
        assert_eq!(std::fs::read(dir.join("takes/saved.wav")).unwrap(), b"RIFF");
        assert_eq!(changes(&mut events, &pid).len(), 2);
    }

    #[tokio::test]
    async fn project_routes_move_restore_and_reject_stale_windows_without_extra_notices() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let state = AppState::new(root.path());
        let dir = state.workspace.join(&pid);
        let path = format!("/projects/{pid}");
        let restore = format!("{path}/restore");
        let router = crate::build_router(state);
        let app = router.clone().layer(axum::Extension(TestBin { delete: move_to_bin, restore: return_from_bin }));
        let denied = router.layer(axum::Extension(TestBin {
            delete: |_| Err("delete denied".into()),
            restore: |_| Err("no item".into()),
        }));
        let mut pages = [crate::app::subscribe_project_events(), crate::app::subscribe_project_events()];
        let (status, original) = send(&app, window_request("GET", &path, "one", Value::Null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(original["name"], "Книга");
        let stale = || window_request("PUT", &format!("{path}?rev=1"), "one", original.clone());
        let delete = || window_request("DELETE", &path, "two", Value::Null);
        let undo = || window_request("POST", &restore, "two", Value::Null);
        let (status, error) = send(&denied, delete()).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error["detail"], "delete denied");
        assert_eq!(send(&app, request("GET", &path, Value::Null)).await.1, original);
        assert_eq!(send(&app, delete()).await, (StatusCode::OK, json!({"deleted":pid})));
        assert!(!dir.exists());
        assert!(dir.with_extension("bin").join("takes/saved.wav").is_file());
        assert_eq!(send(&app, delete()).await.0, StatusCode::NOT_FOUND);
        let (status, error) = send(&denied, undo()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"], "restore_failed");
        assert_eq!(send(&app, stale()).await.0, StatusCode::CONFLICT);
        assert!(!dir.exists());
        assert!(listed(&app).await.is_empty());
        for page in &mut pages {
            assert_eq!(changes(page, &pid), [
                json!({"changed":"project", "pid":pid, "by":"window:two", "deleted":true}),
                json!({"changed":"projects", "pid":pid, "by":"window:two"}),
            ]);
        }
        assert_eq!(send(&app, undo()).await, (StatusCode::OK, json!({"restored":pid})));
        let (status, error) = send(&app, undo()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"], "project_exists");
        let (status, error) = send(&app, stale()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"], PROJECT_CHANGED);
        let read = app.clone().oneshot(request("GET", &path, Value::Null)).await.unwrap();
        assert_eq!(read.headers()["x-project-rev"], "2");
        assert_eq!(serde_json::from_slice::<Value>(&to_bytes(read.into_body(), usize::MAX).await.unwrap()).unwrap(), original);
        assert_eq!(std::fs::read(dir.join("takes/saved.wav")).unwrap(), b"RIFF");
        assert_eq!(listed(&app).await[0]["pid"], pid);
        for page in &mut pages {
            assert_eq!(changes(page, &pid), [
                json!({"changed":"project", "pid":pid, "by":"window:two", "restored":true}),
                json!({"changed":"projects", "pid":pid, "by":"window:two"}),
            ]);
        }
    }

    #[tokio::test]
    async fn put_back_and_interrupted_listening_restore_need_an_explicit_retry_on_the_same_path() {
        for interrupted in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let neighbor = saved_project(root.path());
            let state = AppState::new(root.path());
            let pid = sp::new_id();
            let dir = state.workspace.join(&pid);
            let path = format!("/projects/{pid}");
            let recording = crate::listening::ListenProject::new("Audio", "source.wav", "recording");
            crate::listening::save(&state.workspace, &pid, &recording).unwrap();
            std::fs::write(dir.join("source.wav"), b"audio").unwrap();
            let mut data = serde_json::to_value(recording).unwrap();
            data["legacy"] = json!({"kept":true});
            std::fs::write(dir.join("project.json"), data.to_string()).unwrap();
            let app = crate::build_router(state).layer(axum::Extension(TestBin {
                delete: move_to_bin,
                restore: |dir| {
                    return_from_bin(dir)?;
                    Err("interrupted after move".into())
                },
            }));
            let get = || request("GET", &path, Value::Null);
            let retry = || request("POST", &format!("{path}/restore"), Value::Null);
            assert_eq!(send(&app, get()).await, (StatusCode::OK, data.clone()));
            assert_eq!(listed(&app).await.len(), 2);
            assert_eq!(send(&app, request("DELETE", &path, Value::Null)).await.0, StatusCode::OK);
            let mut page = crate::app::subscribe_project_events();
            if interrupted {
                let (status, error) = send(&app, retry()).await;
                assert!(!status.is_success());
                assert_eq!(error["detail"], "interrupted after move");
            } else {
                return_from_bin(&dir).unwrap();
            }
            assert_eq!(send(&app, get()).await.0, StatusCode::CONFLICT);
            let cards = listed(&app).await;
            assert_eq!(cards.len(), 1);
            assert_eq!(cards[0]["pid"], neighbor);
            let source = dir.join("source.wav");
            std::fs::rename(&source, dir.join("missing")).unwrap();
            let (status, error) = send(&app, retry()).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(error["error"], "restore_failed");
            assert_eq!(std::fs::read_to_string(dir.join("project.json")).unwrap(), data.to_string());
            assert_eq!(send(&app, get()).await.0, StatusCode::CONFLICT);
            assert!(changes(&mut page, &pid).is_empty());
            std::fs::rename(dir.join("missing"), source).unwrap();
            assert_eq!(send(&app, retry()).await, (StatusCode::OK, json!({"restored":pid})));
            assert_eq!(send(&app, get()).await, (StatusCode::OK, data));
            let cards = listed(&app).await;
            assert_eq!(cards.len(), 2);
            assert!(cards.iter().any(|v| v["pid"] == pid && v["kind"] == crate::listening::KIND));
            assert_eq!(changes(&mut page, &pid), [
                json!({"changed":"project", "pid":pid, "by":"api", "restored":true}),
                json!({"changed":"projects", "pid":pid, "by":"api"}),
            ]);
        }
    }

    #[tokio::test]
    async fn broken_pending_blocks_reads_and_moves_but_a_dictionary_error_keeps_its_card() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let neighbor = saved_project(root.path());
        let state = AppState::new(root.path());
        let pending = state.workspace.join(&pid).join("save.pending");
        std::fs::write(&pending, b"invalid").unwrap();
        std::fs::write(state.workspace.join(&neighbor).join("dictionary.json"), b"{").unwrap();
        let app = crate::build_router(state).layer(axum::Extension(TestBin {
            delete: |_| panic!("cannot delete a broken snapshot"),
            restore: |_| panic!("cannot restore a broken snapshot"),
        }));
        let mut page = crate::app::subscribe_project_events();
        for (method, suffix) in [("GET", ""), ("DELETE", ""), ("POST", "/restore")] {
            let (status, error) = send(&app, request(method, &format!("/projects/{pid}{suffix}"), Value::Null)).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert!(error["detail"].as_str().unwrap().contains("save.pending"), "{error}");
        }
        let (status, result) = send(&app, request("GET", "/projects", Value::Null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["projects"].as_array().unwrap().len(), 1);
        assert_eq!(result["projects"][0]["pid"], neighbor);
        assert!(result["projects"][0]["dictionary_error"].as_str().unwrap().contains("dictionary.json"));
        assert_eq!(result["errors"][0]["pid"], pid);
        assert!(result["errors"][0]["detail"].as_str().unwrap().contains("save.pending"));
        let (status, error) = send(&app, request("GET", &format!("/projects/{neighbor}"), Value::Null)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(error["detail"].as_str().unwrap().contains("dictionary.json"));
        assert_eq!(std::fs::read(pending).unwrap(), b"invalid");
        assert!(changes(&mut page, &pid).is_empty());
    }

    /// A project as the window saved it: a name, settings, a cast, characters and a block whose take is on disk.
    fn saved_project(root: &Path) -> String {
        let pid = sp::new_id();
        let dir = root.join("workspace").join(&pid);
        std::fs::create_dir_all(dir.join("takes")).unwrap();
        std::fs::write(dir.join("takes/saved.wav"), b"RIFF").unwrap();
        let mut project = SpeechProject { name: "Книга".into(), ..Default::default() };
        project.settings.lang = "ru".into();
        project.settings.voice = Some("Рассказчик".into());
        project.cast.insert("Автор".into(), "Ливанов".into());
        project.characters.insert("Анна".into(), sp::Character { gender: "female".into(), age: "adult".into() });
        project.book = Some(sp::BookMeta { title: "Книга".into(), author: "Кто-то".into(), cover: None });
        project.chapters = vec![sp::Chapter {
            id: sp::new_id(),
            title: "Глава".into(),
            blocks: vec![sp::Block {
                id: sp::new_id(),
                speaker: "Автор".into(),
                text: "Старый текст.".into(),
                takes: vec![sp::Take { n: 1, file: "saved.wav".into(), duration: 1.5, ..Default::default() }],
                active: Some(1),
                ..Default::default()
            }],
        }];
        crate::speech::save(&root.join("workspace"), &pid, &project).unwrap();
        pid
    }

    /// The (speaker, text) of every block in the project the route answered with.
    fn blocks(project: &Value) -> Vec<(String, String)> {
        project["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|chapter| chapter["blocks"].as_array().into_iter().flatten())
            .map(|block| (block["speaker"].as_str().unwrap_or_default().to_string(), block["text"].as_str().unwrap_or_default().to_string()))
            .collect()
    }

    async fn create_and_reopen(app: &Router, body: Value) -> Value {
        let (status, result) = send(app, request("POST", "/projects", body)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert!(result.get("existing").is_none());
        let pid = result["project_id"].as_str().unwrap();
        assert!(sp::is_pid(pid));
        let (status, reopened) = send(app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{reopened}");
        assert_eq!(reopened, result["project"]);
        result
    }

    #[tokio::test]
    async fn drama_fixture_creation_private_snapshot_and_put_boundary() {
        if !crate::mcp::isolated_test("speech::api::route_tests::drama_fixture_creation_private_snapshot_and_put_boundary") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let api = crate::build_router(state.clone());
        for value in [
            json!({"text":"Book", "drama_ipa_mode":"plain"}),
            json!({"corpus":"ru_hard", "drama_ipa_mode":"ipa"}),
            json!({"corpus":"ru_drama_ipa", "drama_ipa_mode":null}),
            json!({"corpus":"ru_drama_ipa", "drama_ipa_mode":"other"}),
            json!({"corpus":"ru_drama_ipa", "engine":"higgs"}),
        ] {
            assert_eq!(send(&api, request("POST", "/projects", value)).await.0, StatusCode::BAD_REQUEST);
        }
        let ordinary = create_and_reopen(&api, json!({"text":"Book", "key":"other"})).await;
        let other = &ordinary["project"];
        assert!(other["settings"].get("drama_ipa_mode").is_none());
        let mut forged = other.clone();
        forged["settings"]["drama_ipa_mode"] = json!("plain");
        let uri = format!("/projects/{}", ordinary["project_id"].as_str().unwrap());
        assert!(!send(&api, request("PUT", &uri, forged)).await.0.is_success());
        let conflict = json!({"corpus":"ru_drama_ipa", "key":"other"});
        assert_eq!(send(&api, request("POST", "/projects", conflict)).await.0, StatusCode::CONFLICT);
        let created = create_and_reopen(&api, json!({"corpus":"ru_drama_ipa"})).await;
        let pid = created["project_id"].as_str().unwrap();
        let book = &created["project"];
        assert_eq!(book["settings"]["drama_ipa_mode"], "plain");
        assert!(book["settings"]["voice"].is_null());
        let row = &book["chapters"][0]["blocks"][3];
        let bid = row["id"].as_str().unwrap();
        let path = crate::speech::project_path(&state.workspace, pid);
        let before = std::fs::read(&path).unwrap();
        let rev = project_revision_at(&state.workspace.join(pid)).unwrap();
        let preview = |rev| AppState::author_drama_ipa_request(8797, pid, bid, rev);
        let (status, reply) = send(&api, preview(rev)).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["source"], row["text"]);
        assert_eq!(reply["engine_text"], row["text"]);
        assert_eq!(reply["expected_effective_text"], row["text"]);
        assert_eq!(reply["available"], false);
        assert_eq!(send(&api, preview(rev + 1)).await.0, StatusCode::CONFLICT);
        let mut duplicate = preview(rev);
        duplicate.headers_mut().append("x-project-rev", rev.into());
        assert_eq!(send(&api, duplicate).await.0, StatusCode::BAD_REQUEST);
        let mut arbitrary = preview(rev);
        *arbitrary.body_mut() = Body::from(json!({"pid":pid,"bid":bid,"text":"Other"}).to_string());
        assert_eq!(send(&api, arbitrary).await.0, StatusCode::BAD_REQUEST);
        let mut changed = book.clone();
        changed["settings"]["drama_ipa_mode"] = json!("compat");
        assert!(!send(&api, request("PUT", &format!("/projects/{pid}"), changed)).await.0.is_success());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[tokio::test]
    async fn corpus_projects_keep_only_the_selected_texts_and_the_studio_narrator() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let neighbor = saved_project(root.path());
        let state = AppState::new(root.path());
        let paths = paths(&state);
        let app = crate::build_router(state);
        let mut practice = std::collections::HashSet::new();
        for (id, lang, count) in [
            ("ru_acting", "ru", 24),
            ("ru_prosody", "ru", 5),
            ("zh_acting", "zh", 32),
            ("zh_acting_holdout", "zh", 4),
        ] {
            let result = create_and_reopen(&app, json!({
                "name": "  Pilot  ", "corpus": id, "text": "Ignored request text", "split": "lines",
                "files": [{"name": "other-book.txt", "text": "Ignored file text"}]
            })).await;
            let pid = result["project_id"].as_str().unwrap();
            assert_ne!(pid, neighbor);
            let saved = crate::speech::load(&paths.workspace, pid).unwrap();
            assert_eq!(saved.settings.lang, lang);
            assert_eq!(saved.blocks().count(), count);
            let mut expected = crate::speech::corpus::optional_project(id, "Pilot", &t!("speech-narrator")).unwrap();
            expected.created = saved.created;
            expected.chapters[0].id = saved.chapters[0].id.clone();
            for (block, actual) in expected.chapters[0].blocks.iter_mut().zip(saved.blocks()) {
                block.id = actual.id.clone();
                if id == "zh_acting" {
                    practice.insert(actual.text.clone());
                } else if id == "zh_acting_holdout" {
                    assert!(!practice.contains(&actual.text));
                }
            }
            assert_eq!(saved, expected, "{id}");
            assert_eq!(result["project"], shown(&paths, pid, &expected), "{id}");
        }
    }

    #[tokio::test]
    async fn optional_corpora_skip_library_autopick_but_keep_an_explicit_voice() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        std::fs::create_dir_all(&state.voices_dir).unwrap();
        std::fs::write(state.voices_dir.join("Sample.wav"), b"RIFF").unwrap();
        let app = crate::build_router(state);
        let engine = crate::engines::DRAMA_TTS;
        let ordinary = create_and_reopen(&app, json!({"engine": engine, "text": "A book."})).await;
        assert_eq!(ordinary["project"]["settings"]["voice"], "Sample");
        assert_eq!(blocks(&ordinary["project"]), [(t!("speech-narrator"), "A book.".into())]);
        let hard = create_and_reopen(&app, json!({"engine": engine, "corpus": "ru_hard"})).await;
        assert_eq!(hard["project"]["settings"]["voice"], "Sample");
        let phrases: Vec<_> = crate::speech::corpus::phrases().iter().map(|p| (t!("speech-narrator"), p.text.to_string())).collect();
        assert_eq!(blocks(&hard["project"]), phrases);
        for id in ["ru_acting", "ru_prosody", "zh_acting", "zh_acting_holdout"] {
            let result = create_and_reopen(&app, json!({"engine": engine, "corpus": id})).await;
            let project: SpeechProject = serde_json::from_value(result["project"].clone()).unwrap();
            assert_eq!(project.settings.engine, engine);
            assert_eq!(project.settings.voice, None, "{id}");
            assert!(project.cast.is_empty() && project.blocks().all(|block| block.voice.is_none()));
            let explicit = create_and_reopen(&app, json!({"engine": engine, "corpus": id, "voice": "Sample"})).await;
            assert_eq!(explicit["project"]["settings"]["voice"], "Sample", "{id}");
        }
    }

    #[tokio::test]
    async fn invalid_corpora_are_refused_before_key_lookup_and_never_consume_the_key() {
        async fn reject_invalid(app: &Router) {
            for corpus in [
                json!("unknown"), json!("ru_drama_ipa "), json!(""), json!(" "), json!("ru_hard "),
                json!(" ru_acting"), json!("ZH_ACTING"), json!("../ru_acting"), json!(r"..\zh_acting"),
                json!("speech-studio-ru-acting.json"), Value::Null, json!(false), json!(42), json!([]), json!({}),
            ] {
                let body = json!({"key": "retry", "corpus": corpus, "text": "Not a book"});
                let (status, error) = send(app, request("POST", "/projects", body)).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{corpus}: {error}");
                assert_eq!(error["error"], "bad_project");
                let id = corpus.as_str().map_or_else(|| corpus.to_string(), str::to_string);
                assert_eq!(error["detail"], t!("speech-corpus-unknown", corpus = id));
            }
        }

        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let neighbor = saved_project(root.path());
        let workspace = root.path().join("workspace");
        let project_bytes = |pid: &str| std::fs::read(workspace.join(pid).join("project.json")).unwrap();
        let original = project_bytes(&neighbor);
        let app = crate::build_router(AppState::new(root.path()));
        let valid = json!({"key": "retry", "corpus": "zh_acting_holdout"});
        reject_invalid(&app).await;
        assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 1);
        assert_eq!(project_bytes(&neighbor), original);

        let created = create_and_reopen(&app, valid.clone()).await;
        assert_eq!(blocks(&created["project"]).len(), 4);
        let pid = created["project_id"].as_str().unwrap();
        let saved = project_bytes(pid);
        reject_invalid(&app).await;
        let (status, repeated) = send(&app, request("POST", "/projects", valid)).await;
        assert_eq!(status, StatusCode::OK, "{repeated}");
        assert_eq!(repeated["existing"], true);
        assert_eq!(repeated["project_id"], pid);
        assert_eq!(repeated["project"], created["project"]);
        assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 2);
        assert_eq!(project_bytes(&neighbor), original);
        assert_eq!(project_bytes(pid), saved);
    }

    #[tokio::test]
    async fn replacing_the_text_keeps_the_project_and_the_takes_of_the_removed_blocks() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (status, replaced) = send(&app, request("POST", &format!("/projects/{pid}/text"), json!({ "text": "Первый абзац.\n\nВторой абзац.", "split": "blank" }))).await;
        assert_eq!(status, StatusCode::OK, "{replaced}");
        assert_eq!((replaced["name"].as_str(), replaced["settings"]["lang"].as_str()), (Some("Книга"), Some("ru")));
        assert_eq!((replaced["settings"]["voice"].as_str(), replaced["cast"]["Автор"].as_str()), (Some("Рассказчик"), Some("Ливанов")));
        assert_eq!(replaced["characters"]["Анна"]["age"].as_str(), Some("adult"));
        assert_eq!(replaced["book"]["title"].as_str(), Some("Книга"), "the book metadata stays");
        assert_eq!(
            blocks(&replaced),
            vec![
                (t!("speech-narrator"), "Первый абзац.".to_string()),
                (t!("speech-narrator"), "Второй абзац.".to_string())
            ],
            "unlabelled prose goes to the studio's narrator, not to a character of the old text"
        );
        assert!(root.path().join("workspace").join(&pid).join("takes/saved.wav").is_file(), "the take of a removed block stays on disk");
        let (status, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(blocks(&read), blocks(&replaced), "the project file holds the replaced text");
    }

    #[tokio::test]
    async fn an_empty_text_clears_the_project_and_it_still_loads() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (status, cleared) = send(&app, request("POST", &format!("/projects/{pid}/text"), json!({ "text": "", "split": "paragraphs" }))).await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        assert_eq!(cleared["chapters"], json!([]), "no chapter is left");
        assert_eq!(cleared["cast"]["Автор"].as_str(), Some("Ливанов"), "the cast stays");
        let (status, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "a cleared project still loads: {read}");
        assert_eq!(read["chapters"], json!([]));
    }

    #[tokio::test]
    async fn the_replace_route_refuses_no_text_and_an_unknown_split() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let app = crate::build_router(crate::AppState::new(root.path()));
        for (body, key) in [
            (json!({ "split": "blank" }), "speech-text-required"),
            (json!({ "text": "Новый текст.", "split": "sentences" }), "speech-split-unknown"),
        ] {
            let (status, error) = send(&app, request("POST", &format!("/projects/{pid}/text"), body.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {error}");
            assert_eq!(error["error"].as_str(), Some("bad_project"));
            let detail = error["detail"].as_str().unwrap_or_default();
            assert!(!detail.is_empty() && detail != key, "the message comes from the catalogues: {error}");
        }
        let (status, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(blocks(&read), vec![("Автор".to_string(), "Старый текст.".to_string())], "a refused replace leaves the project as it was");
    }

    #[tokio::test]
    async fn a_dialogue_first_project_keeps_the_character_as_the_speaker_and_replaces_text_with_the_narrator() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("workspace");
        let narrator = t!("speech-narrator");
        let pid = sp::new_id();
        // первый блок — реплика персонажа, проза рассказчика идёт дальше
        let project = sp::from_lines("Книга", "Анна: Ты опоздал.\nОлег: Автобус.\nОна вздохнула.", &narrator);
        assert_eq!(project.blocks().next().map(|b| b.speaker.as_str()), Some("Анна"), "the first block is a character's line");
        crate::speech::save(&ws, &pid, &project).unwrap();
        let app = crate::build_router(crate::AppState::new(root.path()));
        for body in [
            json!({ "text": "Новый текст.", "split": "blank" }),
            json!({ "text": "Новый текст.", "split": "blank", "narrator": "Рассказчик" }),
        ] {
            let (status, replaced) = send(&app, request("POST", &format!("/projects/{pid}/text"), body.clone())).await;
            assert_eq!(status, StatusCode::OK, "{body}: {replaced}");
            let expected = body["narrator"].as_str().map(str::to_string).unwrap_or_else(|| narrator.clone());
            assert_eq!(
                blocks(&replaced),
                vec![(expected, "Новый текст.".to_string())],
                "{body}: the unlabelled prose is the narrator's, not the first dialogue speaker's"
            );
        }
    }

    /// The whole-project save takes the same read-modify-write lock as a background job and the text replacement: a PUT
    /// that read the project before another save must not write its old chapters back after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_project_save_waits_for_the_shared_project_lock() {
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let ws = root.path().join("workspace");
        let project = crate::speech::load(&ws, &pid).unwrap();
        let body = serde_json::to_value(&project).unwrap();
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        let edit_pid = pid.clone();
        // a background edit holds the project inside speech::edit until released
        let background = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, &edit_pid, |_project| {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let save = {
            let app = app.clone();
            let pid = pid.clone();
            tokio::spawn(async move { send(&app, request("PUT", &format!("/projects/{pid}"), body)).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(!save.is_finished(), "the whole-project PUT waits for the project's read-modify-write lock");
        go_tx.send(()).unwrap();
        let (status, _) = save.await.unwrap();
        background.join().unwrap();
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_replacement_waits_for_another_edit_and_does_not_lose_its_change() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let pid = saved_project(root.path());
        let ws = root.path().join("workspace");
        let app = crate::build_router(crate::AppState::new(root.path()));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let edit_ws = ws.clone();
        let edit_pid = pid.clone();
        // фоновая правка (движок, задача) держит проект внутри speech::edit, пока не отпустят
        let background = std::thread::spawn(move || {
            crate::speech::edit(&edit_ws, &edit_pid, |project| {
                project.name = "Новое имя".into();
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
            .unwrap();
        });
        started_rx.recv().unwrap();
        let replacement = {
            let app = app.clone();
            let pid = pid.clone();
            tokio::spawn(async move { send(&app, request("POST", &format!("/projects/{pid}/text"), json!({ "text": "Новый текст.", "split": "blank" }))).await })
        };
        // замена не может сохранить проект, пока замок правки занят: даём ей дойти до замка и отпускаем
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        go_tx.send(()).unwrap();
        let (status, replaced) = replacement.await.unwrap();
        background.join().unwrap();
        assert_eq!(status, StatusCode::OK, "{replaced}");
        let (_, read) = send(&app, request("GET", &format!("/projects/{pid}"), Value::Null)).await;
        assert_eq!(read["name"].as_str(), Some("Новое имя"), "the replacement keeps the change the other edit made");
        assert_eq!(blocks(&read), vec![(t!("speech-narrator"), "Новый текст.".to_string())], "the replacement is the one saved");
    }

    #[tokio::test]
    async fn manual_live_delete_is_refused_while_active_and_restore_pins_the_returned_project() {
        use chrono::TimeZone;

        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = crate::speech::live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let t0 = chrono::Utc
            .with_ymd_and_hms(2025, 1, 31, 12, 30, 0)
            .single()
            .unwrap()
            .timestamp() as u64;
        let clock = crate::speech::say::archive::test_clock(t0);
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-speech-window", "window-a".parse().unwrap());
        assert_eq!(
            direct(
                crate::speech::talk::archive_policy_put(
                    State(state.clone()),
                    headers,
                    Json(json!({"revision":"0", "retention":"none"})),
                )
                .await,
            )
            .await
            .0,
            StatusCode::OK
        );
        let _window = crate::speech::live::events(axum::extract::Query(HashMap::new())).await;
        let (status, made) = direct(
            crate::speech::say::start(State(state.clone()), Json(json!({"name":"Manual Live"}))).await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{made}");
        let pid = made["session"].as_str().unwrap().to_owned();
        let dir = state.workspace.join(&pid);
        let user_bytes = b"kept by the person";
        std::fs::write(dir.join("keep.bin"), user_bytes).unwrap();

        let refused = delete(
            State(state.clone()),
            AxPath(pid.clone()),
            Some(axum::Extension(TestBin {
                delete: |_| panic!("active Live reached the recycle bin"),
                restore: return_from_bin,
            })),
        )
        .await;
        let (status, refusal) = direct(refused).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(refusal["error"], "say_archive_busy");
        assert_eq!(refusal["detail"], t!("say-archive-busy"));
        assert!(dir.is_dir() && !dir.with_extension("bin").exists());

        let closed = crate::speech::say::text(
            State(state.clone()),
            AxPath(pid.clone()),
            Json(json!({"text":"", "end":true})),
        )
        .await;
        assert_eq!(direct(closed).await.0, StatusCode::OK);
        let marker_path = dir.join(".live-session.json");
        let marker: Value = serde_json::from_slice(&std::fs::read(&marker_path).unwrap()).unwrap();
        assert_eq!(marker["status"], "ended");
        assert_eq!(marker["ended_at"], t0);
        assert_eq!(marker["expires_at"], t0);
        assert_eq!(marker["pinned"], false);

        clock.set(t0 + 10);
        assert!(crate::speech::say::archive::cleanup_allowed(&state.workspace, &state.jobs, &pid).await);

        let bin = TestBin {
            delete: move_to_bin,
            restore: return_from_bin,
        };
        let (status, deleted) = direct(
            delete(State(state.clone()), AxPath(pid.clone()), Some(axum::Extension(bin.clone()))).await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert_eq!(deleted, json!({"deleted": pid}));
        let moved = dir.with_extension("bin");
        assert!(moved.is_dir() && !dir.exists());
        let moved_marker: Value =
            serde_json::from_slice(&std::fs::read(moved.join(".live-session.json")).unwrap()).unwrap();
        assert_eq!(moved_marker["pinned"], true);
        assert_eq!(std::fs::read(moved.join("keep.bin")).unwrap(), user_bytes);

        let (status, restored) = direct(
            restore(State(state.clone()), AxPath(pid.clone()), Some(axum::Extension(bin))).await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        assert_eq!(restored, json!({"restored": pid}));
        assert_eq!(std::fs::read(dir.join("keep.bin")).unwrap(), user_bytes);
        let restored_marker: Value = serde_json::from_slice(&std::fs::read(&marker_path).unwrap()).unwrap();
        assert_eq!(restored_marker["pinned"], true);
        assert!(!crate::speech::say::archive::cleanup_allowed(&state.workspace, &state.jobs, &pid).await);

        let live_uri: axum::http::Uri = "/projects?scope=live".parse().unwrap();
        let live = direct(
            list(
                State(state.clone()),
                Query::try_from_uri(&live_uri).unwrap(),
            )
            .await,
        )
        .await;
        assert_eq!(live.0, StatusCode::OK);
        assert!(live.1["projects"].as_array().unwrap().is_empty());
        let library_uri: axum::http::Uri = "/projects".parse().unwrap();
        let library = direct(
            list(
                State(state),
                Query::try_from_uri(&library_uri).unwrap(),
            )
            .await,
        )
        .await;
        assert_eq!(library.0, StatusCode::OK);
        let card = library.1["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|card| card["pid"] == pid)
            .unwrap();
        assert!(card.get("live").is_none());
    }
}
