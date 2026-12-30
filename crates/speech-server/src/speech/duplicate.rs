use super::{
    acting_api::Expected, api, ipa_annotations as notes,
    project::{reset_moved_checks, Block, SpeechProject},
    say::archive, storage, SpeechPaths,
};
use crate::{app, platform::workspace::is_pid, AppState};
use axum::{
    body::Bytes,
    extract::{rejection::BytesRejection, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    revision: u64,
    ids: Vec<String>,
}

const INVALID: &str = "invalid duplicate selection";

pub(crate) async fn duplicate_blocks(
    State(state): State<AppState>, Path(pid): Path<String>, Extension(Expected(expected)): Extension<Expected>,
    headers: HeaderMap, body: Result<Bytes, BytesRejection>,
) -> Response {
    if app::agent::by_agent(&headers) || app::current_actor() != "window:main" {
        return app::refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(error) => return app::refuse(error.status(), "bad_request", "body"),
    };
    // Struct deserialization alone also accepts a positional JSON array.
    if !is_pid(&pid) || bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return app::refuse(StatusCode::BAD_REQUEST, "bad_request", "target");
    }
    let Ok(Selection { revision, ids }) = serde_json::from_slice(&bytes) else {
        return app::refuse(StatusCode::BAD_REQUEST, "bad_request", "selection");
    };
    if expected.is_some_and(|rev| rev != revision) {
        return app::refuse(StatusCode::CONFLICT, app::PROJECT_CHANGED, "revision");
    }
    let result = tokio::task::spawn_blocking(app::carry(move || {
        if app::project_revision_at(&state.workspace.join(&pid))? != revision {
            return Err(app::PROJECT_CHANGED.into());
        }
        let change = notes::Change::Duplicate { paths: api::paths(&state), ids };
        storage::edit_ipa(&state.workspace, &pid, revision, change)
    })).await;
    match result {
        Ok(Ok(json)) => (
            [("content-type", "application/json".to_owned()), ("x-project-rev", (revision + 1).to_string())],
            json,
        ).into_response(),
        Ok(Err(e)) if e.starts_with(app::PROJECT_CHANGED) =>
            app::refuse(StatusCode::CONFLICT, app::PROJECT_CHANGED, "revision"),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) if e == INVALID || e.starts_with("invalid stored IPA annotations:")
            || e.contains("invalid ipa_annotations") || e == "foreign IPA project"
            || e.ends_with("is not a speech project") =>
            app::refuse(StatusCode::UNPROCESSABLE_ENTITY, "invalid_selection", "selection"),
        Ok(Err(e)) if e == "protected IPA block" =>
            app::refuse(StatusCode::FORBIDDEN, "protected_block", "block"),
        Ok(Err(e)) if e == "missing IPA project" =>
            app::refuse(StatusCode::NOT_FOUND, "not_found", "project"),
        Ok(Err(_)) => app::refuse(StatusCode::SERVICE_UNAVAILABLE, "project_unavailable", "project"),
        Err(_) => app::refuse(StatusCode::INTERNAL_SERVER_ERROR, "project_unavailable", "project"),
    }
}

pub(super) fn apply(paths: &SpeechPaths, pid: &str, book: &mut SpeechProject, ids: Vec<String>) -> Result<String, String> {
    if app::current_actor() != "window:main" || archive::card(&paths.workspace, pid).is_some() {
        return Err("protected IPA block".into());
    }
    notes::check_identity(&paths.workspace, pid)?;
    let selected: HashSet<_> = ids.iter().collect();
    if selected.is_empty() || selected.len() != ids.len() || ids.iter().any(|id| id.trim().is_empty()) {
        return Err(INVALID.into());
    }
    super::validation::validate_book(book).map_err(|_| INVALID)?;
    let mut copies = HashMap::new();
    let mut ordered = Vec::with_capacity(ids.len());
    for block in book.blocks().filter(|block| selected.contains(&block.id)) {
        if block.hidden || block.text.trim().is_empty() {
            return Err(INVALID.into());
        }
        let id = crate::platform::ids::new_id();
        copies.insert(block.id.clone(), id.clone());
        ordered.push(id);
    }
    if copies.len() != selected.len() {
        return Err(INVALID.into());
    }

    let mut next = book.clone();
    for chapter in &mut next.chapters {
        if !chapter.blocks.iter().any(|block| copies.contains_key(&block.id)) {
            continue;
        }
        for source in std::mem::take(&mut chapter.blocks) {
            let copy = copies.get(&source.id).map(|id| Block {
                id: id.clone(),
                speaker: source.speaker.clone(),
                text: source.text.clone(),
                voice: source.voice.clone(),
                direction: source.direction.clone(),
                engine: source.engine.clone(),
                lang: source.lang.clone(),
                params: source.params.clone(),
                seed_override: source.seed_override,
                fx: source.fx.clone(),
                ..Default::default()
            });
            chapter.blocks.push(source);
            chapter.blocks.extend(copy);
        }
    }
    // The editor transition restores private notes from the locked original;
    // never submit them as part of a replacement document.
    next.ipa_annotations = None;
    reset_moved_checks(&mut next, book);
    book.check_editor_history(&next).map_err(|_| INVALID)?;
    if let Some(notes) = &mut next.ipa_annotations {
        notes.duplicate_active(&copies);
    }
    super::validation::validate_book(&next).map_err(|_| INVALID)?;
    *book = next;
    api::duplicate_reply(paths, pid, book, &ordered)
}
