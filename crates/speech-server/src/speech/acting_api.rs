use crate::{app, AppState};
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde_json::{json, Value};
use uuid::Uuid;

pub(crate) mod line;
pub(crate) mod capture {
    include!("acting_api/capture.rs");

    impl Captures {
        pub(super) fn live_line(&self, id: Uuid, nonce: Uuid) -> bool {
            self.entry(id).is_ok_and(|entry| entry.lock().is_ok_and(|recording| {
                recording.access.nonce == nonce && !recording.cancelled && !recording.consumed
                    && recording.signal.is_some() && recording.confirmed.as_ref().is_some_and(|sample| {
                        sample.storage == Storage::Session && sample.purpose == Purpose::Line && sample.consent
                    })
            }))
        }

        pub(super) fn with_line<T>(
            &self, state: &AppState, headers: &HeaderMap, access: &Access, id: Uuid,
            operation: impl FnOnce(&PerformanceSample, &[f32]) -> Result<T, String>,
        ) -> Result<T, String> {
            self.with_source(state, headers, access, id, false, |_, sample, pcm, _| operation(sample, pcm))
        }

        pub(super) fn with_source<T>(
            &self, state: &AppState, headers: &HeaderMap, access: &Access, id: Uuid, reopened: bool,
            operation: impl FnOnce(&speech::SpeechProject, &PerformanceSample, &[f32], Option<blake3::Hash>) -> Result<T, String>,
        ) -> Result<T, String> {
            let pid = &access.owner.pid;
            if reopened {
                access.check_block(state, headers, None)?;
                return storage::with_writer(&state.workspace, pid, access.revision, |book| {
                    let sample = book.performance.iter().flat_map(|doc| doc.samples.iter().flatten())
                        .find(|s| s.id == id.to_string()).ok_or("request_conflict")?;
                    if !sample.transcript.as_ref().is_some_and(|t| t.confirmed) {
                        return Err("request_conflict".into());
                    }
                    let (selected, hash) = project_line(state, headers, access, book, sample)?;
                    operation(book, sample, &selected, Some(hash))
                });
            }
            let entry = self.entry(id)?;
            let recording = entry.lock().map_err(|_| "acting_unavailable")?;
            recording.verify(state, headers, &access.owner)?;
            let sample = recording.confirmed.as_ref().ok_or("request_conflict")?;
            let project = sample.storage == Storage::Project;
            if recording.access.block != access.block || recording.access.role != access.role
                || recording.access.revision.checked_add(u64::from(project)) != Some(access.revision)
                || recording.consumed || sample.purpose != Purpose::Line || !sample.consent
                || sample.id != id.to_string()
            {
                return Err("request_conflict".into());
            }
            access.check_target(state, headers, Purpose::Line, sample.reading.as_ref())?;
            storage::with_writer(&state.workspace, pid, access.revision, |book| {
                let selected;
                let (pcm, wav_hash) = if project {
                    let (frames, hash) = project_line(state, headers, access, book, sample)?;
                    selected = frames;
                    (selected.as_slice(), Some(hash))
                } else {
                    (recording.signal.as_deref().ok_or("request_conflict")?, None)
                };
                if sample.audio.from >= sample.audio.to || pcm.len() != (sample.audio.to - sample.audio.from) as usize {
                    return Err("request_conflict".into());
                }
                operation(book, sample, pcm, wav_hash)
            })
        }

        #[cfg(test)]
        pub(super) fn style_signal(
            &self, state: &AppState, headers: &HeaderMap, access: Access, storage: Storage,
        ) -> Uuid {
            self.test_signal(state, headers, access, storage, None)
        }

        #[cfg(test)]
        pub(super) fn test_signal(
            &self, state: &AppState, headers: &HeaderMap, access: Access, storage: Storage,
            reading: Option<TextRevision>,
        ) -> Uuid {
            let purpose = if reading.is_some() { Purpose::Line } else { Purpose::Style };
            let mut draft = Draft::new(access.clone(), purpose, reading.clone(), storage);
            let id = draft.id();
            let signal = (0..16000).map(|i| 0.3 * (i as f32 * std::f32::consts::TAU / 80.0).sin()).collect();
            draft.start(state, headers, id, purpose, Input::Synthetic(signal, vec![0.0], false)).unwrap();
            let source = draft.stop(state, headers, id, purpose).unwrap();
            let start = Start {
                request_id: Uuid::new_v4().to_string(), block_id: access.block.clone(), role_id: access.role.clone(),
                purpose, reading, storage, sample_lang: "ru".into(),
            };
            let mut recording = Recording {
                access, start, draft: Some(draft), source: Some(source), confirmed: None,
                signal: None, consumed: false, cancelled: false,
            };
            let action = Confirm {
                request_id: Uuid::new_v4().to_string(), ticket: id.to_string(), from: 200, to: 16000,
                consent: true, purpose, storage,
            };
            let (mut draft, sample, selected) = recording.prepare(&action).unwrap();
            draft.confirm(state, headers, id, &sample, |pcm, rate, _| {
                if storage == Storage::Project {
                    storage::with_writer(&state.workspace, "book", 1, |book| {
                        save_project_sample(state, "book", book, &recording.access.block, &selected, pcm, rate)
                    })?;
                } else {
                    recording.signal = Some(pcm.to_vec());
                }
                Ok(())
            }).unwrap();
            recording.confirmed = Some(selected);
            self.0.lock().unwrap().insert(id, Arc::new(Mutex::new(recording)));
            id
        }

        // Deletion takes the recording lock before the project writer.
        pub(in crate::speech) fn with_confirmed<T>(
            &self, state: &AppState, headers: &HeaderMap, access: &Access, id: Uuid,
            operation: impl FnOnce(&PerformanceSample) -> Result<T, String>,
        ) -> Result<T, String> {
            let entry = self.entry(id)?;
            let recording = entry.lock().map_err(|_| "acting_unavailable")?;
            recording.verify(state, headers, &access.owner)?;
            if recording.access.block != access.block || recording.access.role != access.role
                || recording.access.revision != access.revision
            {
                return Err("request_conflict".into());
            }
            let sample = recording.confirmed.as_ref().ok_or("request_conflict")?;
            if sample.storage == Storage::Project {
                return Err("request_conflict".into());
            }
            operation(sample)
        }
    }
}
mod lease;
mod agent;
pub(crate) use agent::{agent_tool, bridge_focus, CLIENT};
pub(crate) mod audition {
    include!("acting_api/audition.rs");

    impl History {
        pub(super) fn private_jobs(&self) -> Arc<Mutex<HashSet<String>>> {
            self.private_jobs.clone()
        }
    }
}
pub(crate) mod batch;
pub(crate) mod batch_route;
mod render;
pub(crate) mod reference_review;
mod reattest;
mod plans {
    include!("acting_api/plans.rs");

    impl Preview {
        pub(super) fn reattest(
            self, state: &AppState, headers: &HeaderMap, number: u32,
        ) -> Result<super::render::Published, String> {
            let prepared = self.prepared.as_ref().ok_or("incomplete preview")?;
            let (pid, bid) = prepared.access.target();
            self.recheck(state, headers, pid, bid, &prepared.candidate).map_err(|_| "stale preview")?;
            let book = acting::read_book(&api::paths(state), pid, prepared.candidate.expected_revision)?;
            let Prepared { calculation, candidate, .. } = self.prepared.ok_or("incomplete preview")?;
            let Calculation { inputs, rows, plan, keys, reference } = calculation;
            if inputs.policy.is_some() { return Err("reference review required".into()); }
            let recorded = inputs.recorded_plan(&book, &rows, plan, &keys, number)?;
            let recipe = Recipe { candidate, plan: recorded, keys, artifacts: inputs.artifacts, reference };
            super::render::Published::from_book(&api::paths(state), recipe, &book, number, true)
        }
    }

    pub(super) fn line_inputs(
        paths: &SpeechPaths, book: &SpeechProject, bid: &str, revision: u64,
    ) -> Result<(language::Preview, Vec<scenes::Row>, BTreeSet<u32>), Status> {
        let block = book.blocks().find(|b| b.id == bid && !b.hidden).ok_or(Stale)?;
        let rows = trajectory(paths, book, bid, revision)?.rows;
        let context = acting::context(book, block, &rows).map_err(|_| Stale)?;
        let mut choice = selection(book, context.binding)?;
        choice.focus = None;
        if book.settings.auto_stress && crate::engines::stress::installed(&paths.repo_root) {
            return Err(Inapplicable);
        }
        let preview = choice.prepare(paths, book, block)?;
        if Some(&preview.reading) != context.binding.reading.as_ref() { return Err(Stale); }
        let allowed = permitted(paths, book, block, &choice)?;
        Ok((preview, rows, allowed))
    }
}
pub(crate) use plans::style_plan;
pub(crate) mod prosody_cancel;
pub(super) use lease::PackageTicket;
pub(crate) mod reading;
mod unlink;
pub(crate) use unlink::unlink;
#[derive(Clone, Default)]
pub(crate) struct Leases {
    sessions: lease::Leases,
    gaps: prosody_cancel::Gaps,
    readings: reading::History,
    styles: plans::StyleHistory,
    references: reference_review::Reviews,
    lines: line::History,
    auditions: audition::History,
    batches: batch_route::History,
    pub(crate) captures: capture::Captures,
}

impl std::ops::Deref for Leases {
    type Target = lease::Leases;

    fn deref(&self) -> &Self::Target {
        &self.sessions
    }
}
#[cfg(test)]
mod lease_tests;
#[cfg(test)]
mod capture_tests;

#[derive(Clone)]
pub(crate) struct Expected(pub(crate) Option<u64>);

#[derive(Clone)]
pub(crate) struct BatchEnabled;

const NONCE: &str = "x-acting-nonce";

pub(crate) async fn enabled(State(state): State<AppState>, request: Request, next: axum::middleware::Next) -> Response {
    if !state.acting.current().m1 {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Owner {
    window: String,
    editor: String,
    pid: String,
}

fn denied() -> Response {
    app::refuse(StatusCode::FORBIDDEN, "acting_window_only", "window")
}

fn credentials(headers: &HeaderMap, pid: String) -> Result<(Owner, Option<Uuid>), Response> {
    let single = |key: &str| {
        let mut values = headers.get_all(key).iter();
        let value = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(value)
    };
    let window = single("x-speech-window").ok_or_else(denied)?;
    let editor = single("x-acting-editor").ok_or_else(denied)?;
    if app::agent::by_agent(headers) || app::current_actor() != format!("window:{window}") || !crate::platform::workspace::is_pid(&pid)
        || editor.is_empty() || editor.len() > 64
        || !editor.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(denied());
    }
    let nonce = if headers.contains_key(NONCE) {
        let raw = single(NONCE).ok_or_else(denied)?;
        let id = Uuid::parse_str(raw).map_err(|_| denied())?;
        if id.to_string() != raw {
            return Err(denied());
        }
        Some(id)
    } else {
        None
    };
    Ok((Owner { window: window.into(), editor: editor.into(), pid }, nonce))
}

fn changed() -> Response {
    app::refuse(StatusCode::CONFLICT, app::PROJECT_CHANGED, "revision")
}

tokio::task_local! {
    static HISTORY_READ: String;
}

fn snapshot(state: &AppState, pid: &str, expected: Option<u64>) -> Result<(u64, Value), Response> {
    let workspace = &state.workspace;
    let dir = workspace.join(pid);
    let unavailable = || app::refuse(StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "project");
    if !super::project_path(workspace, pid).try_exists().map_err(|_| unavailable())? {
        return Err(app::refuse(StatusCode::NOT_FOUND, "not_found", "project"));
    }
    let revision = || app::project_revision_at(&dir).map_err(|_| unavailable());
    let rev = revision()?;
    if super::say::archive::card(workspace, pid).is_some() {
        return Err(denied());
    }
    if expected.is_some_and(|base| base != rev) {
        return Err(changed());
    }
    let project = super::load(workspace, pid).map_err(|_| unavailable())?;
    // Storage authenticates foreign recorded plans against the import receipt.
    // Only discovery and the nested raw-take reader may see those plans.
    if !HISTORY_READ.try_with(|target| target == pid).is_ok_and(|reading| reading) {
        project.validate_performance_pid(pid).map_err(|_| denied())?;
    }
    if rev != revision()? {
        return Err(changed());
    }
    let roles: std::collections::BTreeMap<_, _> = project.performance.iter()
        .flat_map(|doc| doc.characters.iter().flatten())
        .map(|role| (&role.speaker, &role.id)).collect();
    let safe = |id: &str| !id.trim().is_empty() && !matches!(id, "." | "..")
        && !id.contains(['/', '\\', ':']) && !id.chars().any(char::is_control);
    let mut seen = std::collections::HashSet::new();
    if roles.values().any(|id| !safe(id)) || project.blocks().any(|block| !safe(&block.id) || !seen.insert(&block.id)) {
        return Err(unavailable());
    }
    let blocks: Vec<_> = project.blocks().filter(|block| !block.hidden && !block.text.trim().is_empty())
        .map(|block| json!({"id":block.id, "role_id":roles.get(&block.speaker)})).collect();
    Ok((rev, json!({
        "pid":pid, "rev":rev, "m1":true, "m2":false, "capture":false,
        "batchEnabled":false,
        "blocks":blocks, "roles":roles.values().collect::<Vec<_>>(),
        "ttl_seconds":lease::TTL.as_secs()
    })))
}

pub(crate) async fn discover(
    State(state): State<AppState>, Path(pid): Path<String>, Extension(Expected(expected)): Extension<Expected>,
    batch: Option<Extension<BatchEnabled>>, private: Option<Extension<line::PrivateEnabled>>,
    lines: Option<Extension<line::LineEnabled>>, headers: HeaderMap,
) -> Result<Response, Response> {
    let (owner, nonce) = credentials(&headers, pid)?;
    let leases = state.acting_leases.clone();
    if let Some(id) = nonce {
        leases.verify(&owner, id)?;
    }
    let book = owner.pid.clone();
    let available = !state.acting.current().m2;
    let (rev, mut body) = app::joined(tokio::task::spawn_blocking(app::carry(move || {
        HISTORY_READ.sync_scope(book.clone(), || snapshot(&state, &book, expected))
    })).await)??;
    body["batchEnabled"] = json!(batch.is_some() && available);
    if lines.is_some() && available {
        body["capture"] = json!(true);
        body["lineEnabled"] = json!(true);
    }
    body["linePrivateAuditionEnabled"] = json!(private.is_some() && available);
    let id = leases.open(owner, nonce)?;
    leases.discovery(id, rev, batch.is_some() && available, private.is_some() && available)?;
    let mut response = Json(body).into_response();
    let mut token = HeaderValue::from_str(&id.to_string()).expect("UUID header");
    token.set_sensitive(true);
    response.headers_mut().insert(NONCE, token);
    response.headers_mut().insert("x-project-rev", rev.into());
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(crate) async fn close(
    State(state): State<AppState>, Path(pid): Path<String>, headers: HeaderMap,
) -> Result<StatusCode, Response> {
    let (owner, nonce) = credentials(&headers, pid)?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.close(&owner, nonce)?;
    state.acting_leases.gaps.forget(nonce)?;
    state.acting_leases.readings.forget(nonce)?;
    state.acting_leases.styles.forget(nonce)?;
    state.acting_leases.references.forget(nonce)?;
    state.acting_leases.lines.forget(nonce)?;
    state.acting_leases.auditions.forget(nonce).await;
    Ok(StatusCode::NO_CONTENT)
}
