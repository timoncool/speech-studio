use super::*;
use crate::engines::qwen_tts;
use crate::performance::types::{prepare_reference, Candidate, Requested, Source, VoiceKind};
use crate::speech::{acting::language, api, jobs::{self, acting}, SpeechProject};
use crate::voices::{self, VoiceGeneration};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestBody {
    action: String,
    request_id: String,
    block_id: String,
    role_id: String,
    mode: Requested,
    decision: Option<Decision>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    consent: bool,
    played: Vec<[u32; 2]>,
    transcript: Option<String>,
}

pub(super) struct Review {
    id: String,
    revision: u64,
    block: String,
    engine: String,
    voice: String,
    generation: VoiceGeneration,
    mode: Requested,
    rate: u32,
    pcm: Vec<f32>,
    limit: f64,
    issued: Instant,
}

impl Review {
    pub(super) fn adapter_input(&self) -> Result<(&[f32], crate::performance::types::PreparedReference<'_>), &'static str> {
        if self.mode == Requested::Auto { return Err("explicit_mode_required"); }
        let sent = prepare_reference(&self.engine, VoiceKind::Clone, Some(self.mode), self.generation.transcript())
            .map_err(|_| "transcript_required")?.ok_or("unsupported_reference")?;
        if sent.ref_text.is_some_and(|text| text.contains('\0')) { return Err("invalid_transcript"); }
        Ok((&self.pcm, sent))
    }

    fn confirm(&self, decision: &Decision) -> Result<(), &'static str> {
        if !decision.consent || self.adapter_input()?.1.ref_text != decision.transcript.as_deref() {
            return Err("reference_mismatch");
        }
        let mut next = 0;
        for &[from, to] in &decision.played {
            if from != next || to <= from { return Err("incomplete_playback"); }
            next = to;
        }
        if next as usize != self.pcm.len() || self.issued.elapsed() < Duration::from_secs_f64(self.pcm.len() as f64 / self.rate as f64) {
            return Err("incomplete_playback");
        }
        Ok(())
    }

    pub(super) fn verify(&self, state: &AppState, book: &SpeechProject) -> Result<(), &'static str> {
        let block = book.blocks().find(|b| b.id == self.block).ok_or("missing_block")?;
        if book.engine_of(block) != self.engine || book.voice_of(block).as_ref() != Some(&self.voice)
            || block.match_previous.is_some() || block.own_ref.is_some()
            || limit(state, &self.engine) != self.limit
        {
            return Err("reference_changed");
        }
        self.generation.verify(&state.voices_dir).map_err(|_| "reference_changed")
    }
}

fn limit(state: &AppState, engine: &str) -> f64 {
    let seconds = jobs::ref_limit(&state.models_root);
    if engine == qwen_tts::ENGINE_STRESS { seconds.min(qwen_tts::STRESS_REF_SECS) } else { seconds }
}

pub(super) fn whole_wav(bytes: &[u8], limit: f64) -> Result<(u32, u32), &'static str> {
    let invalid = "invalid_reference_wav";
    let mut cursor = std::io::Cursor::new(bytes);
    let reader = hound::WavReader::new(&mut cursor).map_err(|_| invalid)?;
    let spec = reader.spec();
    let rate = spec.sample_rate;
    if spec.channels != 1 { return Err(invalid); }
    let frames = reader.duration();
    drop(reader);
    if rate == 0 || frames == 0 || !matches!(spec.bits_per_sample, 8 | 16 | 24 | 32)
        || u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| invalid)?) as u64 + 8 != bytes.len() as u64
        || cursor.position() + u64::from(frames) * u64::from(spec.bits_per_sample / 8) != bytes.len() as u64
    {
        return Err(invalid);
    }
    if !limit.is_finite() || frames as f64 / rate as f64 > limit { return Err("reference_duration"); }
    Ok((rate, frames))
}

fn listen(state: &AppState, book: &SpeechProject, revision: u64, request: &RequestBody)
    -> Result<(Review, Vec<u8>), &'static str>
{
    let block = book.blocks().find(|b| b.id == request.block_id).ok_or("missing_block")?;
    let engine = book.engine_of(block);
    let voice = book.voice_of(block).ok_or("missing_voice")?;
    if !qwen_tts::is_engine(engine) || request.mode == Requested::Auto
        || crate::engines::get(engine).is_none_or(|e| e.presets.iter().any(|p| p.id == voice))
    {
        return Err("explicit_qwen_clone_required");
    }
    let dir = &state.voices_dir;
    let generation = VoiceGeneration::read(dir, &voice).map_err(|_| "invalid_voice")?.ok_or("missing_voice")?;
    let permitted = |input: &VoiceGeneration| matches!(input.card().consent.as_str(), "own" | "permitted" | "public");
    if !permitted(&generation) { return Err("voice_permission_required"); }
    let parent = &generation.card().variant_of;
    if !parent.is_empty() && !VoiceGeneration::read(dir, parent).map_err(|_| "invalid_parent")?
        .as_ref().is_some_and(permitted)
    {
        return Err("parent_permission_required");
    }
    let path = voices::lookup_audio(dir, &voice).map_err(|_| "invalid_voice")?.ok_or("missing_voice")?;
    if path.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("wav")) { return Err("wav_required"); }
    let held = voices::RenderInput::open(&path).map_err(|_| "invalid_voice")?;
    let limit = limit(state, engine);
    let size = held.file().metadata().map_err(|_| "invalid_voice")?.len();
    if !limit.is_finite() || limit <= 0.0 || size > ((limit * 384_000.0 * 4.0) as u64).saturating_add(65536) {
        return Err("reference_duration");
    }
    let bytes = std::fs::read(&*path).map_err(|_| "invalid_voice")?;
    if blake3::hash(&bytes).to_hex().as_str() != generation.revision() { return Err("reference_changed"); }
    let (rate, frames) = whole_wav(&bytes, limit)?;
    let (samples, actual) = crate::audio::wavio::read_mono_f32(&path).map_err(|_| "invalid_reference_wav")?;
    if actual != rate || samples.len() != frames as usize || !samples.iter().any(|v| *v != 0.0)
        || crate::performance::features::admit_native_pcm(&samples).is_err()
    {
        return Err("invalid_reference_pcm");
    }
    held.verify(&path).map_err(|_| "reference_changed")?;
    let review = Review {
        id: request.request_id.clone(), revision, block: block.id.clone(), engine: engine.into(), voice,
        generation, mode: request.mode, rate, pcm: samples, limit, issued: Instant::now(),
    };
    review.adapter_input()?;
    review.verify(state, book)?;
    Ok((review, bytes))
}

#[derive(Clone, Default)]
pub(super) struct Reviews(Arc<Mutex<HashMap<Uuid, (Arc<Review>, bool)>>>);

impl Reviews {
    pub(super) fn consume(&self, headers: &HeaderMap, pid: &str, expected: &Arc<Review>) -> Result<(), String> {
        let (_, nonce) = credentials(headers, pid.into()).map_err(|_| "acting_forbidden")?;
        let nonce = nonce.ok_or("acting_forbidden")?;
        let mut entries = self.0.lock().map_err(|_| "acting_unavailable")?;
        if !entries.get(&nonce).is_some_and(|(review, confirmed)| *confirmed && Arc::ptr_eq(review, expected)) {
            return Err("reference review expired".into());
        }
        entries.remove(&nonce);
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn confirmed(&self, nonce: Uuid) -> Arc<Review> {
        let entries = self.0.lock().unwrap();
        let (review, confirmed) = entries.get(&nonce).unwrap();
        assert!(*confirmed);
        review.clone()
    }

    pub(super) fn forget(&self, nonce: Uuid) -> Result<(), Response> {
        self.0.lock().map_err(|_| denied())?.remove(&nonce);
        Ok(())
    }
}

fn failure(reason: &'static str) -> Response {
    (StatusCode::CONFLICT, Json(json!({"reference":null,"reason":reason}))).into_response()
}

pub(crate) async fn handle(
    State(state): State<AppState>, Path(pid): Path<String>, Extension(Expected(expected)): Extension<Expected>,
    headers: HeaderMap, body: axum::body::Bytes,
) -> Result<Response, Response> {
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let revision = expected.ok_or_else(changed)?;
    let bad = || app::refuse(StatusCode::BAD_REQUEST, "bad_request", "reference");
    let request: RequestBody = serde_json::from_slice(&body).map_err(|_| bad())?;
    let id = Uuid::parse_str(&request.request_id).map_err(|_| bad())?;
    if id.to_string() != request.request_id { return Err(bad()); }
    let access = capture::Access::bind(&state, &headers, pid.clone(), revision,
        request.block_id.clone(), Some(request.role_id.clone())).map_err(|_| denied())?;
    let mut response = app::joined(tokio::task::spawn_blocking(app::carry(move || {
        access.check_block(&state, &headers, None).map_err(|_| changed())?;
        let book = acting::read_book(&api::paths(&state), &pid, revision).map_err(|_| changed())?;
        let reviews = &state.acting_leases.references;
        match (request.action.as_str(), &request.decision) {
            ("reference_audio", None) => {
                reviews.forget(nonce)?;
                let ticket = lease::Ticket::begin(&state, owner, nonce, revision, "reference_audio", id, &body)
                    .map_err(|_| denied())?.ok_or_else(changed)?;
                let (mut review, wav) = listen(&state, &book, revision, &request).map_err(failure)?;
                access.check_block(&state, &headers, None).map_err(|_| changed())?;
                ticket.commit_locked(&state, || {
                    let mut entries = reviews.0.lock().map_err(|_| "acting_unavailable")?;
                    entries.retain(|_, (r, _)| r.issued.elapsed() < lease::TTL);
                    review.issued = Instant::now();
                    entries.insert(nonce, (Arc::new(review), false));
                    Ok(())
                }).map_err(|_| changed())?;
                Ok(([(header::CONTENT_TYPE, "audio/wav")], wav).into_response())
            }
            ("confirm", Some(decision)) => {
                let (review, confirmed) = reviews.0.lock().map_err(|_| denied())?.remove(&nonce).ok_or_else(changed)?;
                if confirmed || review.id != request.request_id || review.revision != revision
                    || review.mode != request.mode || review.block != request.block_id
                {
                    return Err(changed());
                }
                review.verify(&state, &book).map_err(failure)?;
                review.confirm(decision).map_err(failure)?;
                access.check_block(&state, &headers, None).map_err(|_| changed())?;
                let mut entries = reviews.0.lock().map_err(|_| denied())?;
                if entries.contains_key(&nonce) { return Err(changed()); }
                let bound = book.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
                    .any(|b| b.block_id == review.block && b.reference_mode.is_none_or(|mode| mode == review.mode));
                if !bound { return Err(failure("conflicting_reference_binding")); }
                let reply = json!({"confirmed":true,"plan_mode":review.mode});
                entries.insert(nonce, (review, true));
                Ok(Json(reply).into_response())
            }
            _ => Err(bad()),
        }
    })).await)??;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(super) fn approved(
    state: &AppState, headers: &HeaderMap, pid: &str, bid: &str, candidate: &Candidate, book: &SpeechProject,
) -> Result<Option<Arc<Review>>, String> {
    let block = book.blocks().find(|b| b.id == bid).ok_or("missing block")?;
    let engine = book.engine_of(block);
    if !qwen_tts::is_engine(engine) { return Ok(None); }
    let Some(voice) = book.voice_of(block) else { return Ok(None) };
    if crate::engines::get(engine).is_some_and(|e| e.presets.iter().any(|p| p.id == voice)) {
        return Ok(None);
    }
    let (owner, nonce) = credentials(headers, pid.into()).map_err(|_| "acting_forbidden")?;
    let nonce = nonce.ok_or("acting_forbidden")?;
    state.acting_leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
    let entries = state.acting_leases.references.0.lock().map_err(|_| "acting_unavailable")?;
    let (review, confirmed) = entries.get(&nonce).ok_or("reference review required")?;
    if !*confirmed || review.id != candidate.request_id || review.revision != candidate.expected_revision
        || review.block != bid || candidate.match_previous.is_some()
    {
        return Err("reference review mismatch".into());
    }
    Ok(Some(review.clone()))
}

impl Review {
    pub(super) fn inputs(
        &self, state: &AppState, pid: &str, candidate: &Candidate, reading: language::Preview,
        rows: &[crate::performance::scenes::Row], book: &SpeechProject,
    ) -> Result<acting::Inputs, String> {
        self.verify(state, book)?;
        let binding = book.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
            .find(|b| b.block_id == self.block).ok_or("missing binding")?;
        if binding.reference_mode.is_some_and(|mode| mode != self.mode) {
            return Err("conflicting reference binding".into());
        }
        let (pcm, sent) = self.adapter_input()?;
        let mut inputs = acting::Inputs::capture(&api::paths(state), pid, &self.block, candidate, reading, rows)?;
        inputs.bind_reviewed_qwen(self.mode, pcm, self.rate, sent.ref_text)?;
        let piece = inputs.piece().ok_or("missing reference")?;
        let policy = inputs.policy.as_ref().ok_or("missing reference policy")?;
        if inputs.voice_id != self.voice || inputs.engine != self.engine || policy.source != Source::Library
            || policy.requested != self.mode || piece.text.as_deref() != sent.ref_text
            || piece.audio.from != 0 || piece.audio.to as usize != pcm.len() || piece.audio.sample_rate != self.rate
        {
            return Err("not the reviewed whole reference".into());
        }
        self.verify(state, book)?;
        Ok(inputs)
    }
}
