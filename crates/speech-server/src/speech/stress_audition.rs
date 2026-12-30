pub(crate) mod agent;
mod words;
mod mandarin;
pub(super) mod pinyin_receipt;
pub(crate) use pinyin_receipt::personal;
mod render;
pub(crate) use render::stress_action;
#[cfg(test)]
mod tests;

use std::io::{Read, Seek};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{acting_api::Expected, api, ipa_annotations, jobs, preparation, project, say::archive, storage, text};
use crate::app::{self, refuse, PROJECT_CHANGED};
use crate::engines::{supertonic, tts_host};
use crate::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    take: u32,
    selection: Option<Selection>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Selection {
    Russian(words::Selection),
    Mandarin(mandarin::Selection),
}

#[derive(Clone)]
pub(crate) struct Plans(Arc<Mutex<Vec<Plan>>>, Arc<dyn render::Host>);

impl Default for Plans {
    fn default() -> Self {
        #[cfg(test)]
        if let Some(host) = tests::ROUTER_HOST.take() {
            return Self(Default::default(), host);
        }
        Self(Default::default(), Arc::new(render::Native))
    }
}

struct Plan {
    token: uuid::Uuid,
    expires: Instant,
    window: String,
    snapshot: Value,
    attempt: render::Attempt,
}

impl Plans {
    fn issue(&self, window: String, snapshot: Value) -> Result<uuid::Uuid, &'static str> {
        let mut plans = self.0.lock().map_err(|_| "plans_unavailable")?;
        let now = Instant::now();
        plans.retain(|plan| plan.expires > now || plan.attempt.busy());
        if plans.len() >= 64 { return Err("plans_full"); }
        let token = uuid::Uuid::new_v4();
        let expires = now + Duration::from_secs(120);
        plans.push(Plan { token, expires, window, snapshot, attempt: Default::default() });
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&self.0);
            runtime.spawn(async move {
                tokio::time::sleep_until(expires.into()).await;
                if let Some(plans) = weak.upgrade() {
                    if let Ok(mut plans) = plans.lock() {
                        plans.retain(|plan| plan.token != token || plan.attempt.busy());
                    }
                }
            });
        }
        Ok(token)
    }

    #[cfg(test)]
    pub(super) fn consume(&self, window: &str, token: uuid::Uuid, current: &Value) -> Result<Value, &'static str> {
        let mut plans = self.0.lock().map_err(|_| "plans_unavailable")?;
        let index = plans.iter().position(|plan| plan.token == token && plan.window == window
            && plan.expires > Instant::now() && plan.attempt.fresh() && &plan.snapshot == current).ok_or("stale_preview")?;
        Ok(plans.swap_remove(index).snapshot)
    }
}

type Body = Result<axum::body::Bytes, axum::extract::rejection::BytesRejection>;

pub(crate) async fn stress_words(
    State(state): State<AppState>, Path(ids): Path<(String, String)>,
    Extension(plans): Extension<Plans>,
    Extension(Expected(rev)): Extension<Expected>, headers: HeaderMap, body: Body,
) -> Response {
    serve(state, ids, rev, headers, body, false, plans).await
}

pub(crate) async fn stress_preview(
    State(state): State<AppState>, Path(ids): Path<(String, String)>,
    Extension(Expected(rev)): Extension<Expected>, Extension(plans): Extension<Plans>,
    headers: HeaderMap, body: Body,
) -> Response {
    serve(state, ids, rev, headers, body, true, plans).await
}

async fn serve(
    state: AppState, (pid, bid): (String, String), revision: Option<u64>, headers: HeaderMap,
    body: Body, preview: bool, plans: Plans,
) -> Response {
    let window = app::current_actor();
    if window != "window:main" || app::agent::by_agent(&headers) {
        return refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let Some(rev) = revision else {
        return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision");
    };
    if !crate::platform::workspace::is_pid(&pid) || bid.trim().is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "target");
    }
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(error) => return refuse(error.status(), "bad_request", "body"),
    };
    let named = serde_json::from_slice::<Value>(&bytes).is_ok_and(|body| {
        body.is_object() && match body.get("selection") {
            Some(selection) => preview && selection.is_object(),
            None => !preview,
        }
    });
    let request = match serde_json::from_slice::<Request>(&bytes) {
        Ok(request) if named && request.take > 0 => request,
        _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "body"),
    };
    let paths = api::paths(&state);
    let result = tokio::task::spawn_blocking(app::carry(move || {
        let workspace = &paths.workspace;
        let dir = workspace.join(&pid);
        if archive::card(workspace, &pid).is_some() { return Err("protected_block".into()); }
        storage::with_snapshot_lock(workspace, &pid, false, |snapshot| {
            if app::project_revision_at(&dir)? != rev { return Err(PROJECT_CHANGED.into()); }
            ipa_annotations::check_identity(workspace, &pid)?;
            let book = storage::load_snapshot(workspace, &pid, snapshot)?;
            let (_, writable) = ipa_annotations::target(&book, &bid)?;
            let block = book.blocks().find(|b| b.id == bid).ok_or("missing_block")?;
            let mut list = words::scan(&block.text);
            for note in ipa_annotations::current(&pid, &book, &bid)? {
                for word in &mut list {
                    if word.start < note.source.to as usize && word.end > note.source.from as usize {
                        word.reason = Some("protected_note");
                    }
                }
            }
            let mut reply = json!({"rev":rev, "block_id":bid, "take":request.take, "source":block.text,
                "preview_token":null, "reason":null});
            let source = if !writable {
                Err("protected_block")
            } else if block.takes.iter().any(|t| t.n == request.take && t.seed == 0)
                && !explicit_zero_seed(&paths, &pid, &bid, request.take, snapshot)?
            {
                Err("missing_contract")
            } else {
                source(&paths, &pid, &book, block, request.take, &list)
            };
            if app::project_revision_at(&dir)? != rev { return Err(PROJECT_CHANGED.into()); }
            if mandarin::eligible(&book, block) {
                return mandarin::reply(request.selection, source, reply, plans, window, &paths, &book, block, rev);
            }
            if let Some(selection) = request.selection {
                let Selection::Russian(selection) = selection else { return Err("unsupported_language".into()) };
                let (prepared, mut snapshot) = source?;
                let index = words::selected(&list, &selection)?;
                if selection.ipa.is_some() { return Err("invalid_ipa".into()); }
                let lexical = words::mark(&block.text, &prepared, index, selection.vowel)?;
                let wire = single_phrase(&lexical)?;
                let projected = words::scan(&wire);
                let chosen = projected.get(index).ok_or("unmapped_text")?;
                let offset = *chosen.vowels.get(selection.vowel).ok_or("unmapped_text")? - chosen.start;
                if !words::mapped(&lexical, &wire)
                    || chosen.literal.chars().nth(offset + 1) != Some('\u{301}')
                {
                    return Err("unmapped_text".into());
                }
                snapshot["rev"] = json!(rev);
                snapshot["selection"] = json!(selection);
                snapshot["method"] = json!("supertonic");
                snapshot["lexical"] = json!(lexical);
                snapshot["engine_text"] = json!(wire);
                match plans.1.build(&paths, &book, block) {
                    Ok(build) => snapshot["build"] = build,
                    Err(_) => {
                        snapshot["build"] = Value::Null;
                        reply["reason"] = json!("missing_release");
                    }
                }
                reply["lexical"] = json!(lexical);
                reply["engine_text"] = json!(wire);
                reply["method"] = json!("supertonic");
                reply["preview_token"] = json!(plans.issue(window, snapshot)?.to_string());
            } else {
                if let Err(reason) = source {
                    reply["reason"] = json!(reason);
                    for word in &mut list { word.reason.get_or_insert(reason); }
                }
                reply["words"] = json!(list);
            }
            Ok(reply)
        })
    })).await;
    match result {
        Ok(Ok(reply)) => Json(reply).into_response(),
        Ok(Err(error)) if error == PROJECT_CHANGED || error == "stale_take" =>
            refuse(StatusCode::CONFLICT, "project_changed", "snapshot"),
        Ok(Err(error)) if error == "missing_contract" =>
            (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"reason":error,"preview_token":null}))).into_response(),
        Ok(Err(error)) if matches!(error.as_str(), "protected_block" | "protected_note" | "invalid_occurrence"
            | "invalid_vowel" | "invalid_ipa" | "invalid_grapheme" | "invalid_stress" | "no_vowels"
            | "missing_source" | "unsupported_language" | "unsupported_engine" | "unmapped_text"
            | "multiple_phrases" | "personal_reading" | "preparation_failed" | "invalid_source"
            | "unsupported_markup" | "plans_full" | "invalid_pinyin") => refuse(StatusCode::UNPROCESSABLE_ENTITY, &error, "selection"),
        _ => refuse(StatusCode::SERVICE_UNAVAILABLE, "project_unavailable", "project"),
    }
}

// Take deserialization defaults an omitted seed to zero, which is also a valid host result.
fn explicit_zero_seed(
    paths: &jobs::SpeechPaths, pid: &str, bid: &str, number: u32, snapshot: &storage::Recovery,
) -> Result<bool, String> {
    let path = crate::speech::project_path(&paths.workspace, pid);
    let live;
    let bytes = match snapshot.get(&path) {
        Some(Some((bytes, _))) => bytes,
        Some(None) => return Err("missing_source".into()),
        None => {
            live = std::fs::read(path).map_err(|e| e.to_string())?;
            &live
        }
    };
    let data: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Ok(data["chapters"].as_array().into_iter().flatten()
        .flat_map(|c| c["blocks"].as_array().into_iter().flatten())
        .filter(|b| b["id"] == bid)
        .flat_map(|b| b["takes"].as_array().into_iter().flatten())
        .any(|t| t["n"] == number && t["seed"].as_u64() == Some(0)))
}

fn single_phrase(lexical: &str) -> Result<String, &'static str> {
    let pieces = text::pieces(lexical);
    let [text::Piece::Say(say)] = pieces.as_slice() else { return Err("multiple_phrases") };
    let (wire, ignored) = text::for_engine(say, "ru", supertonic::ENGINE);
    if ignored.stress || wire.trim().is_empty() { return Err("unmapped_text"); }
    let phrases = text::phrases(&wire, supertonic::MAX_CHARS);
    if phrases.len() != 1 || text::sentences(&wire).iter().filter(|s| !s.trim().is_empty()).count() != 1 {
        return Err("multiple_phrases");
    }
    Ok(phrases[0].0.clone())
}

fn source(
    paths: &jobs::SpeechPaths, pid: &str, book: &project::SpeechProject, block: &project::Block,
    number: u32, list: &[words::Word],
) -> Result<(String, Value), &'static str> {
    let lang = book.lang_of(block);
    let zh = mandarin::eligible(book, block);
    if !zh && crate::text::prep::block_lang(&block.text, lang) != "ru" { return Err("unsupported_language"); }
    if book.performance.iter().flat_map(|p| p.bindings.iter().flatten())
        .any(|b| b.block_id == block.id && (b.reading.is_some() || b.language_plan.is_some()))
    {
        return Err("personal_reading");
    }
    let mut matches = block.takes.iter().filter(|take| take.n == number);
    let take = matches.next().ok_or("missing_source")?;
    if matches.next().is_some() || block.active != Some(number) || !matches!(take.source.as_str(), "synth" | "multitake")
        || take.text_inferred || take.text != block.text || take.cut.is_some() || take.comparison.is_some()
        || take.matched_audio.is_some() || take.seed >= tts_host::SEED_RANGE
    {
        return Err("stale_take");
    }
    let engine = book.engine_of(block);
    if !zh && engine == crate::engines::models::DRAMA_TTS {
        // The fixture permit only admits a first render of its fixed corpus, never a saved take.
        return Err("missing_contract");
    }
    if !zh && engine != supertonic::ENGINE { return Err("unsupported_engine"); }
    if block.own_ref.is_some() || project::continuation_source(book, block).is_some()
        || take.native_speed != 1.0 || take.engine != jobs::engine_tag(paths, book, engine)
    {
        return Err("invalid_source");
    }
    if zh {
        if !block.direction.is_empty() || block.text.contains(['<','>','|','[',']','{','}'])
            || !ipa_annotations::current(pid, book, &block.id).map_err(|_| "protected_note")?.is_empty()
        {
            return Err("unsupported_markup");
        }
    } else if !block.text.chars().all(|c| matches!(c, 'А'..='я' | 'Ё' | 'ё' | '\u{301}' | '\u{308}' | '\u{306}'
        | '+' | '-' | ' ' | '\t' | '\r' | '\n' | '.' | ',' | '!' | '?' | ':' | ';' | '…' | '«' | '»' | '—' | '–' | '"'))
        || list.iter().any(|w| !matches!(w.reason, None | Some("protected_note" | "no_vowels")))
    {
        return Err("unsupported_markup");
    }
    let voice = book.voice_of(block);
    let manifest = crate::engines::get(engine).ok_or("unsupported_engine")?;
    let preset = voice.as_deref().or_else(|| manifest.presets.first().map(|p| p.id)).ok_or("invalid_source")?;
    if preset != take.voice || (!zh && !supertonic::VOICES.contains(&preset)) { return Err("stale_take"); }
    let reference = if zh { mandarin::reference(paths, take)? } else { Value::Null };
    let mut params = book.checked_params(block).map_err(|_| "invalid_source")?;
    if params.model_profile.is_some() { return Err("missing_contract"); }
    params.seed_mode = "fixed".into();
    params.seed = take.seed;
    let entries = jobs::checked_dictionary(paths, book).map_err(|_| "preparation_failed")?;
    let opts = preparation::opts(paths, book, lang, engine, voice.as_deref(), &entries,
        project::stress_applies(book, block, &block.text));
    let prepared = preparation::prepare(&block.text, &opts).map_err(|_| "preparation_failed")?;
    if prepared.steps.iter().any(|s| s.layer == "dictionary") || !prepared.broken.is_empty()
        || if zh { prepared.text != block.text.trim() } else { !words::mapped(&block.text, &prepared.text) }
    {
        return Err("unmapped_text");
    }
    let wire = if zh {
        // The original Drama take uses the adapter's quote folding. Native pinyin
        // keeps the author's punctuation and scalar positions in prepared.text.
        let (adapted, _) = text::for_engine(&prepared.text, "zh", engine);
        if adapted.chars().count() != prepared.text.chars().count()
            || !prepared.text.chars().zip(adapted.chars()).all(|(original, output)| {
                original == output || matches!(output, '"' | '\'')
            })
        {
            return Err("unmapped_text");
        }
        adapted
    } else {
        single_phrase(&prepared.text)?
    };
    if wire != prepared.engine_text || jobs::block_identity(paths, book, block)
        .map_err(|_| "preparation_failed")?.render != take.key
    {
        return Err("stale_take");
    }
    let stem = format!("{}-{number}", block.id);
    if !api::safe_file(&take.file) || take.file.contains(':')
        || !matches!(take.file.strip_prefix(&stem), Some(".wav" | ".flac"))
    {
        return Err("invalid_source");
    }
    let dir = jobs::takes_dir(paths, pid);
    let file = dir.join(&take.file);
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !file.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() == take.bytes)
    {
        return Err("missing_source");
    }
    let mut audio = std::fs::File::open(file).map_err(|_| "missing_source")?;
    let digest = blake3::Hasher::new().update_reader(&mut audio).map_err(|_| "invalid_source")?.finalize();
    audio.rewind().map_err(|_| "invalid_source")?;
    if take.file.ends_with(".flac") {
        let mut magic = [0; 4];
        audio.read_exact(&mut magic).map_err(|_| "invalid_source")?;
        if &magic != b"fLaC" || take.bytes <= 42 { return Err("invalid_source"); }
    } else {
        let reader = hound::WavReader::new(audio).map_err(|_| "invalid_source")?;
        if reader.duration() == 0 { return Err("invalid_source"); }
    }
    let snapshot = json!({
        "root":paths.repo_root, "workspace":paths.workspace, "models":paths.models_root, "pid":pid,
        "bid":block.id, "source":block.text, "take":take.n, "key":take.key, "file":take.file,
        "audio":digest.to_hex().to_string(), "language":if zh { "zh" } else { "ru" }, "voice":preset, "reference":reference,
        "seed":take.seed, "params":params, "dictionary":entries, "model":take.engine,
        "version":env!("CARGO_PKG_VERSION"), "preparation":preparation::fingerprint(&block.text, &opts),
        "original_wire":wire, "original_take":take, "direction":block.direction
    });
    Ok((prepared.text, snapshot))
}
