use super::{credentials, lease::Ticket, snapshot, Owner};
use crate::performance::types::{digest, Purpose, TextRevision};
use crate::{speech, AppState};
use axum::http::HeaderMap;
use uuid::Uuid;
use crate::app;
use crate::performance::capture::Draft;
use crate::performance::types::{AudioSlice, Availability, PerformanceSample, SampleRef, Storage};
use crate::speech::storage;
use crate::voices::record::Input;
use axum::extract::{MatchedPath, Path, Request, State};
use axum::http::{header, Method, StatusCode};
use axum::response::Response;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct Access {
    owner: Owner,
    nonce: Uuid,
    revision: u64,
    block: String,
    role: Option<String>,
}

impl Access {
    pub(in crate::speech) fn target(&self) -> (&str, &str) {
        (&self.owner.pid, &self.block)
    }

    pub(crate) fn bind(
        state: &AppState, headers: &HeaderMap, pid: String, revision: u64,
        block: String, role: Option<String>,
    ) -> Result<Self, String> {
        let (owner, nonce) = credentials(headers, pid).map_err(|_| "acting_forbidden")?;
        let access = Self { owner, nonce: nonce.ok_or("acting_forbidden")?, revision, block, role };
        access.verify(state, headers)?;
        Ok(access)
    }

    pub(crate) fn verify(&self, state: &AppState, headers: &HeaderMap) -> Result<(), String> {
        let (owner, nonce) = credentials(headers, self.owner.pid.clone()).map_err(|_| "acting_forbidden")?;
        let modes = state.acting.current();
        if owner != self.owner || nonce != Some(self.nonce) || !modes.m1 || modes.m2 {
            return Err("acting_forbidden".into());
        }
        state.acting_leases.verify(&owner, self.nonce).map_err(|_| "acting_forbidden".into())
    }

    pub(crate) fn check_target(
        &self, state: &AppState, headers: &HeaderMap, purpose: Purpose, reading: Option<&TextRevision>,
    ) -> Result<(), String> {
        self.check_block(state, headers, Some((purpose, reading)))
    }

    pub(in crate::speech) fn check_block(
        &self, state: &AppState, headers: &HeaderMap, capture: Option<(Purpose, Option<&TextRevision>)>,
    ) -> Result<(), String> {
        self.verify(state, headers)?;
        let (_, body) = snapshot(state, &self.owner.pid, Some(self.revision))
            .map_err(|response| match response.status() {
                axum::http::StatusCode::CONFLICT => crate::app::PROJECT_CHANGED,
                _ => "acting_forbidden",
            })?;
        let role = serde_json::json!(self.role);
        if !body["blocks"].as_array().is_some_and(|blocks| blocks.iter()
            .any(|b| b["id"] == self.block && b["role_id"] == role))
        {
            return Err("acting_forbidden".into());
        }
        match capture {
            None | Some((Purpose::Style, None)) => (),
            Some((Purpose::Line, Some(selected))) => {
                let book = speech::load(&state.workspace, &self.owner.pid)?;
                let line = book.blocks().find(|b| b.id == self.block).ok_or("acting_forbidden")?;
                let text = digest(&line.text);
                let binding = book.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
                    .find(|b| b.block_id == self.block).and_then(|b| b.reading.as_ref());
                let current = match binding {
                    Some(r) => r.approved && r.selected == *selected
                        && r.original.id == line.id && r.original.digest == text,
                    None => selected.id == line.id && selected.digest == text && selected.rev > 0,
                };
                if !current {
                    return Err("invalid reading".into());
                }
            }
            _ => return Err("invalid capture purpose".into()),
        }
        if crate::app::project_revision_at(&state.workspace.join(&self.owner.pid))
            .map_err(|_| "acting_unavailable")? != self.revision
        {
            return Err(crate::app::PROJECT_CHANGED.into());
        }
        self.verify(state, headers)
    }

    pub(crate) fn begin(
        &self, state: &AppState, id: Uuid, content: &[u8],
    ) -> Result<impl std::future::Future<Output = ()> + Send + 'static + use<>, String> {
        let mut ticket = Ticket::begin(state, self.owner.clone(), self.nonce, self.revision,
            "capture", id, content)?.ok_or("request_conflict")?;
        Ok(async move { ticket.revoked().await })
    }
}

#[cfg(test)]
pub(crate) fn open_test(state: &AppState, headers: &mut HeaderMap) {
    headers.remove(super::NONCE);
    let (owner, _) = credentials(headers, "book".into()).unwrap();
    let nonce = state.acting_leases.open(owner, None).unwrap();
    headers.insert(super::NONCE, nonce.to_string().parse().unwrap());
}

#[derive(Clone, Default)]
pub(crate) struct Captures(Arc<Mutex<HashMap<Uuid, Arc<Mutex<Recording>>>>>);

struct Recording {
    access: Access,
    start: Start,
    draft: Option<Draft>,
    source: Option<AudioSlice>,
    confirmed: Option<PerformanceSample>,
    signal: Option<Vec<f32>>,
    consumed: bool,
    cancelled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    request_id: String,
    block_id: String,
    role_id: Option<String>,
    purpose: Purpose,
    reading: Option<TextRevision>,
    storage: Storage,
    sample_lang: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    request_id: String,
    ticket: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    request_id: String,
    ticket: String,
    from: u32,
    to: u32,
    consent: bool,
    purpose: Purpose,
    storage: Storage,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delete {
    request_id: String,
    ticket: String,
    confirmed: bool,
}

fn uuid(raw: &str) -> Result<Uuid, String> {
    Uuid::parse_str(raw).ok().filter(|id| !id.is_nil() && id.to_string() == raw)
        .ok_or_else(|| "bad_request".into())
}

fn failure(error: &str) -> Response {
    match error {
        "acting_forbidden" => super::denied(),
        "request_conflict" => app::refuse(StatusCode::CONFLICT, "request_conflict", "capture"),
        "bad_request" | "invalid reading" | "invalid capture purpose" =>
            app::refuse(StatusCode::BAD_REQUEST, "bad_request", "capture"),
        e if e.starts_with(app::PROJECT_CHANGED) => super::changed(),
        _ => app::refuse(StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "capture"),
    }
}

const OPERATION: &str = "performance/capture";

pub(crate) async fn handle(
    State(state): State<AppState>,
    Extension(super::Expected(expected)): Extension<super::Expected>,
    Path(params): Path<HashMap<String, String>>, route: MatchedPath,
    #[cfg(test)] waiting: Option<Extension<Arc<tokio::sync::Notify>>>,
    request: Request,
) -> Result<Json<Value>, Response> {
    let (parts, body) = request.into_parts();
    let captures = state.acting_leases.captures.clone();
    let headers = parts.headers;
    let (owner, nonce) = credentials(&headers, params["pid"].clone())?;
    let nonce = nonce.ok_or_else(super::denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let bad = || failure("bad_request");
    let revision = expected.ok_or_else(bad)?;
    if !headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok())
        .and_then(|mime| mime.split(';').next()).is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(bad());
    }
    let bytes = axum::body::to_bytes(body, 8192).await.map_err(|_| bad())?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(bad());
    }
    let action = if parts.method == Method::DELETE { "delete" } else {
        route.as_str().rsplit('/').next().ok_or_else(bad)?
    };
    let start = (action == "start").then(|| serde_json::from_slice::<Start>(&bytes)).transpose().map_err(|_| bad())?;
    let confirm = (action == "confirm").then(|| serde_json::from_slice::<Confirm>(&bytes)).transpose().map_err(|_| bad())?;
    let delete = (action == "delete").then(|| serde_json::from_slice::<Delete>(&bytes)).transpose().map_err(|_| bad())?;
    let stop = action == "stop";
    let control;
    let (request_id, id) = if let Some(s) = &start {
        (&s.request_id, None)
    } else if let Some(c) = &confirm {
        (&c.request_id, Some(&c.ticket))
    } else if let Some(d) = &delete {
        if !d.confirmed || params["sample_id"] != d.ticket { return Err(bad()); }
        (&d.request_id, Some(&d.ticket))
    } else {
        control = serde_json::from_slice::<Control>(&bytes).map_err(|_| bad())?;
        (&control.request_id, Some(&control.ticket))
    };
    let request_id = uuid(request_id).map_err(|_| bad())?;
    let id = id.map(|id| uuid(id)).transpose().map_err(|_| bad())?;
    let identity = [action.as_bytes(), &bytes].concat();
    let result = app::joined(tokio::task::spawn_blocking(app::carry(move || -> Result<Value, String> {
        let ticket = Ticket::begin(&state, owner.clone(), nonce, revision, OPERATION, request_id, &identity)?;
        if let Some(start) = start {
            let mut ticket = ticket.ok_or("request_conflict")?;
            if start.sample_lang.is_empty() || start.sample_lang.len() > 35
                || !start.sample_lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err("bad_request".into());
            }
            let access = Access::bind(&state, &headers, owner.pid, revision, start.block_id.clone(), start.role_id.clone())?;
            let mut draft = Draft::new(access.clone(), start.purpose, start.reading.clone(), start.storage);
            let id = draft.id();
            #[cfg(not(test))]
            let input = Input::Device(None);
            #[cfg(test)]
            let input = Input::Synthetic(vec![0.25, 0.5], vec![-0.5], false);
            draft.start(&state, &headers, id, start.purpose, input)?;
            let recording = Recording {
                access, start, draft: Some(draft), source: None, confirmed: None, signal: None, consumed: false, cancelled: false,
            };
            captures.0.lock().map_err(|_| "acting_unavailable")?.insert(id, Arc::new(Mutex::new(recording)));
            tokio::spawn(async move {
                ticket.revoked().await;
                let removed = captures.0.lock().expect("capture registry").remove(&id);
                tokio::task::spawn_blocking(move || drop(removed)).await.expect("release capture");
            });
            return Ok(json!({"ticket":id.to_string()}));
        }
        let id = id.ok_or("bad_request")?;
        let entry = captures.entry(id)?;
        let mut recording = entry.lock().map_err(|_| "acting_unavailable")?;
        recording.verify(&state, &headers, &owner)?;
        let project = recording.start.storage == Storage::Project;
        let current = app::project_revision_at(&state.workspace.join(&owner.pid))?;
        if confirm.is_none() && delete.is_none() {
            let _ticket = ticket.ok_or("request_conflict")?;
            if recording.confirmed.is_some() { return Err("request_conflict".into()); }
            let purpose = recording.start.purpose;
            let base = recording.access.revision;
            if revision != base && revision != current {
                return Err(app::PROJECT_CHANGED.into());
            }
            if !stop || current != base {
                recording.cancelled = true;
                if let Some(mut draft) = recording.draft.take() {
                    draft.cancel(&state, &headers, id, purpose)?;
                }
                if stop || revision != current {
                    return Err(app::PROJECT_CHANGED.into());
                }
                return Ok(json!({"cancelled":true}));
            }
            let draft = recording.draft.as_mut().ok_or("request_conflict")?;
            let audio = draft.stop(&state, &headers, id, purpose)?;
            let reply = json!({"frames":audio.to,"sample_rate":audio.sample_rate});
            recording.source = Some(audio);
            return Ok(reply);
        }
        if let Some(confirm) = confirm {
            if revision != recording.access.revision || current != revision + u64::from(project && ticket.is_none()) {
                return Err(app::PROJECT_CHANGED.into());
            }
            if let Some(ticket) = ticket {
                let (mut draft, sample, selected) = recording.prepare(&confirm)?;
                let block = recording.access.block.clone();
                drop(recording);
                #[cfg(test)]
                if let Some(Extension(waiting)) = waiting { waiting.notify_one(); }
                draft.confirm(&state, &headers, id, &sample, |pcm, rate, _| {
                    storage::with_writer(&state.workspace, &owner.pid, revision, |book| {
                        // Cancellation can win until the writer is ready to publish.
                        let mut recording = entry.lock().map_err(|_| "acting_unavailable")?;
                        recording.verify(&state, &headers, &owner)?;
                        ticket.commit_locked(&state, || {
                            if project {
                                save_project_sample(&state, &owner.pid, book, &block, &selected, pcm, rate)?;
                            } else {
                                recording.signal = Some(pcm.to_vec());
                            }
                            Ok(())
                        })?;
                        recording.confirmed = Some(selected);
                        Ok(())
                    })
                })?;
            } else {
                state.acting_leases.verify_replay(&owner, nonce, OPERATION, request_id)?;
                let sample = recording.confirmed.as_ref().ok_or("request_conflict")?;
                #[cfg(test)]
                if let Some(Extension(waiting)) = waiting { waiting.notify_one(); }
                storage::with_snapshot_lock(&state.workspace, &owner.pid, false, |snapshot| {
                    if app::project_revision_at(&state.workspace.join(&owner.pid))? != current {
                        return Err(app::PROJECT_CHANGED.into());
                    }
                    if project {
                        let book = storage::load_snapshot(&state.workspace, &owner.pid, snapshot)?;
                        if !book.performance.iter().flat_map(|doc| doc.samples.iter().flatten()).any(|s| s == sample) {
                            return Err("request_conflict".into());
                        }
                    }
                    recording.verify(&state, &headers, &owner)
                })?;
            }
            return Ok(json!({"sample_id":id.to_string(),"storage":confirm.storage}));
        }
        if current != revision { return Err(app::PROJECT_CHANGED.into()); }
        let ticket = ticket.ok_or("request_conflict")?;
        if recording.confirmed.is_none() { return Err("request_conflict".into()); }
        if project {
            storage::delete_sample_guarded(&state.workspace, &owner.pid, &id.to_string(), revision,
                |publish| ticket.commit_locked(&state, publish))?;
        } else {
            storage::with_writer(&state.workspace, &owner.pid, revision, |_| ticket.commit_locked(&state, || {
                recording.signal = None;
                Ok(())
            }))?;
        }
        recording.confirmed = None;
        recording.cancelled = true;
        Ok(json!({"deleted":true}))
    })).await)?;
    result.map(Json).map_err(|error| failure(&error))
}

impl Recording {
    fn verify(&self, state: &AppState, headers: &HeaderMap, owner: &Owner) -> Result<(), String> {
        if self.access.owner != *owner { return Err("acting_forbidden".into()); }
        self.access.verify(state, headers)?;
        if self.cancelled { return Err("request_conflict".into()); }
        Ok(())
    }

    fn prepare(&mut self, action: &Confirm) -> Result<(Draft, PerformanceSample, PerformanceSample), String> {
        let original = self.source.as_ref().ok_or("request_conflict")?;
        if !action.consent || action.purpose != self.start.purpose || action.storage != self.start.storage
            || action.from >= action.to || action.to > original.to
        {
            return Err("bad_request".into());
        }
        let draft = self.draft.take().ok_or("request_conflict")?;
        let id = draft.id();
        let mut sample = PerformanceSample {
            id: id.to_string(), rev: 1, purpose: action.purpose, asset_id: None, audio: original.clone(),
            sample_lang: self.start.sample_lang.clone(), segments: vec![], transcript: None, quality: vec![],
            storage: action.storage, consent: true, availability: Availability::Detached, reading: self.start.reading.clone(),
        };
        let project = action.storage == Storage::Project;
        // Project consent covers retention of the verified source; analysis is limited to the marked interval.
        if !project {
            sample.audio.from = action.from;
            sample.audio.to = action.to;
        }
        let mut selected = sample.clone();
        selected.audio.from = action.from;
        selected.audio.to = action.to;
        if project {
            selected.availability = Availability::Available;
            selected.asset_id = Some(id.to_string());
        }
        Ok((draft, sample, selected))
    }
}

pub(super) fn project_line(
    state: &AppState, headers: &HeaderMap, access: &Access, book: &speech::SpeechProject,
    sample: &PerformanceSample,
) -> Result<(Vec<f32>, blake3::Hash), String> {
    use std::io::Seek;
    let doc = book.performance.as_ref().ok_or("request_conflict")?;
    if sample.storage != Storage::Project || sample.availability != Availability::Available
        || sample.purpose != Purpose::Line || !sample.consent
        || !doc.samples.iter().flatten().any(|s| s == sample)
        || !doc.bindings.iter().flatten().any(|b| b.block_id == access.block
            && b.reading.as_ref().is_some_and(|r| r.approved && Some(&r.selected) == sample.reading.as_ref())
            && b.sample.as_ref().is_some_and(|s| s.id == sample.id && s.purpose == Purpose::Line))
    {
        return Err("request_conflict".into());
    }
    let dir = state.workspace.join(&access.owner.pid);
    let op = storage::operation_id(&dir, sample)?;
    let path = dir.join(format!("performance-{op}.wav"));
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return Err("request_conflict".into());
    }
    let held = crate::voices::RenderInput::open(&path).map_err(|_| "request_conflict")?;
    let mut file = held.file();
    let pcm = storage::verify_sample_pcm(sample, std::io::BufReader::new(&mut file),
        || access.verify(state, headers), true)
        .map_err(|e| if e == "acting_forbidden" { e } else { "request_conflict".into() })?;
    // The persistent hash authenticates PCM, but a retry also binds the WAV container.
    file.rewind().map_err(|_| "request_conflict")?;
    let mut wav = blake3::Hasher::new();
    std::io::copy(&mut file, &mut wav).map_err(|_| "request_conflict")?;
    held.verify(&path).map_err(|_| "request_conflict")?;
    access.verify(state, headers)?;
    Ok((pcm.into_iter().map(|v| v as f32 / 32767.0).collect(), wav.finalize()))
}

pub(crate) fn save_project_sample(
    state: &AppState, pid: &str, book: &speech::SpeechProject, block: &str,
    selected: &PerformanceSample, pcm: &[f32], rate: u32,
) -> Result<blake3::Hash, String> {
    let mut updated = book.clone();
    if updated.performance.is_none() {
        updated.performance = Some(serde_json::from_value(json!({"schema":1})).map_err(|e| e.to_string())?);
    }
    let doc = updated.performance.as_mut().ok_or("acting_unavailable")?;
    if let Some(reading) = &selected.reading {
        let bindings = doc.bindings.get_or_insert_with(Vec::new);
        let binding = match bindings.iter_mut().find(|b| b.block_id == block) {
            Some(binding) => binding,
            None => {
                bindings.push(serde_json::from_value(json!({
                    "schema":1, "blockId":block, "mode":"inherit"
                })).map_err(|e| e.to_string())?);
                bindings.last_mut().ok_or("acting_unavailable")?
            }
        };
        if binding.reading.is_none() {
            let line = book.blocks().find(|line| line.id == block).ok_or("acting_forbidden")?;
            let key = format!("{}@{}", reading.id, reading.rev);
            let text = updated.reading_revisions.entry(key).or_insert_with(|| line.text.clone());
            if *text != line.text || reading.digest != digest(text) {
                return Err("invalid reading".into());
            }
            binding.reading = Some(crate::performance::types::Reading {
                original: reading.clone(), selected: reading.clone(), approved: true,
                requires_translation: false, prepared_digest: reading.digest.clone(),
            });
        }
        binding.sample = Some(SampleRef { id: selected.id.clone(), purpose: selected.purpose });
    }
    doc.samples.get_or_insert_with(Vec::new).push(selected.clone());
    let wav = crate::audio::wavio::encode_wav(pcm, rate as i32, 1);
    let hash = blake3::hash(&wav);
    storage::save_samples(&state.workspace, pid, &updated, &[(selected, &wav)])?;
    Ok(hash)
}

impl Captures {
    fn entry(&self, id: Uuid) -> Result<Arc<Mutex<Recording>>, String> {
        self.0.lock().map_err(|_| "acting_unavailable")?.get(&id).cloned().ok_or_else(|| "acting_forbidden".into())
    }

    pub(crate) fn take_signal(
        &self, state: &AppState, headers: &HeaderMap, pid: String, revision: u64, id: Uuid,
        block: &str, role: Option<&str>,
    ) -> Result<(PerformanceSample, Vec<f32>), String> {
        let (owner, _) = credentials(headers, pid).map_err(|_| "acting_forbidden")?;
        let entry = self.entry(id)?;
        let mut recording = entry.lock().map_err(|_| "acting_unavailable")?;
        recording.verify(state, headers, &owner)?;
        if recording.access.block != block || recording.access.role.as_deref() != role {
            return Err("acting_forbidden".into());
        }
        if recording.consumed { return Err("request_conflict".into()); }
        let sample = recording.confirmed.as_ref().ok_or("request_conflict")?.clone();
        let project = sample.storage == Storage::Project;
        if revision != recording.access.revision + u64::from(project) {
            return Err(app::PROJECT_CHANGED.into());
        }
        let mut target = recording.access.clone();
        target.revision = revision;
        target.check_target(state, headers, sample.purpose, sample.reading.as_ref())?;
        storage::with_writer(&state.workspace, &owner.pid, revision, |book| {
            recording.verify(state, headers, &owner)?;
            let signal = if project {
                if !book.performance.iter().flat_map(|d| d.samples.iter().flatten()).any(|s| s == &sample) {
                    return Err("request_conflict".into());
                }
                let dir = state.workspace.join(&owner.pid);
                let op = storage::operation_id(&dir, &sample)?;
                let wav = std::fs::File::open(dir.join(format!("performance-{op}.wav")))
                    .map_err(|_| "acting_unavailable")?;
                let selected = storage::verify_sample_pcm(&sample, std::io::BufReader::new(wav),
                    || recording.access.verify(state, headers), true)
                    .map_err(|error| if error == "acting_forbidden" { error } else { "acting_unavailable".into() })?;
                selected.into_iter().map(|value| value as f32 / 32767.0).collect()
            } else {
                recording.signal.take().ok_or("request_conflict")?
            };
            recording.access.verify(state, headers)?;
            recording.consumed = true;
            Ok((sample, signal))
        })
    }
}
