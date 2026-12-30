use super::*;
use crate::performance::types::TextRevision;
use crate::speech::{storage, SpeechProject};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Retain {
    pub request_id: String,
    pub review_id: String,
    sample_id: String,
    storage: Storage,
    consent: bool,
    reading: TextRevision,
    transcript: String,
    units: Vec<LineLexicalUnit>,
    pronunciation_confirmed: bool,
}

impl Retain {
    pub(super) fn check(&self, review: &Review, sample: &PerformanceSample) -> Result<(), String> {
        if !self.consent || !self.pronunciation_confirmed || self.storage != Storage::Project
            || sample.storage != Storage::Session || self.sample_id != sample.id
            || self.reading != review.context.selected || self.transcript != review.transcript.text
            || !review.transcript.confirmed || self.transcript.trim().is_empty()
            || self.units.is_empty() || self.units != review.units
        {
            return Err("line_mismatch".into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Receipt {
    sample: PerformanceSample,
    wav_hash: blake3::Hash,
    voice: String,
    dictionary: String,
}

fn reply(sample: &PerformanceSample, revision: u64) -> Response {
    Json(json!({"sample_id":sample.id,"rev":sample.rev,"revision":revision,
        "storage":sample.storage,"reopen_required":true})).into_response()
}

// The session hash includes discarded frames. Only the consented cut can become a new asset.
pub(super) fn cut_hash(pcm: &[f32], rate: u32) -> String {
    let mut hash = Sha256::new();
    hash.update(b"pcm_s16le_mono\0");
    hash.update(rate.to_le_bytes());
    for value in pcm {
        hash.update(((value.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    crate::voices::checked_zip::digest_hex(hash)
}

pub(super) fn publish(
    state: &AppState, book: &SpeechProject, review: &Review, source: &PerformanceSample,
    pcm: &[f32], nonce: Uuid, request: Uuid, disconnected: impl Fn() -> bool,
) -> Result<Response, String> {
    let context = &review.context;
    let revision = context.language_plan_rev.checked_add(1).ok_or("request_conflict")?;
    let mut sample = source.clone();
    sample.id = Uuid::new_v4().to_string();
    sample.asset_id = Some(sample.id.clone());
    sample.availability = Availability::Available;
    sample.storage = Storage::Project;
    sample.transcript = Some(review.transcript.clone());
    sample.audio.to -= sample.audio.from;
    sample.audio.from = 0;
    sample.audio.hash.clone_from(&review.cut_hash);
    let mut receipts = state.acting_leases.lines.1.lock().map_err(|_| "acting_unavailable")?;
    if disconnected() { return Err(crate::jobs::CANCELLED.into()); }
    let wav_hash = capture::save_project_sample(state, &context.project_id, book, &context.block_id,
        &sample, pcm, sample.audio.sample_rate)?;
    let response = reply(&sample, revision);
    receipts.insert((nonce, request), Receipt {
        sample, wav_hash, voice: review.voice.clone(), dictionary: review.dictionary.clone(),
    });
    Ok(response)
}

pub(super) fn replay(
    state: &AppState, headers: &HeaderMap, owner: &Owner, nonce: Uuid, revision: u64,
    block: &str, request: Uuid,
) -> Result<Response, String> {
    let revision = revision.checked_add(1).ok_or("request_conflict")?;
    let receipt = state.acting_leases.lines.1.lock().map_err(|_| "acting_unavailable")?
        .get(&(nonce, request)).cloned().ok_or("request_conflict")?;
    let pid = &owner.pid;
    let access = Access::bind(state, headers, pid.clone(), revision, block.into(), None)?;
    let paths = api::paths(state);
    storage::with_snapshot_lock(&state.workspace, pid, false, |snapshot| {
        if app::project_revision_at(&state.workspace.join(pid))? != revision {
            return Err(app::PROJECT_CHANGED.into());
        }
        let book = storage::load_snapshot(&state.workspace, pid, snapshot).map_err(|_| "request_conflict")?;
        let (_, wav_hash) = capture::project_line(state, headers, &access, &book, &receipt.sample)?;
        if wav_hash != receipt.wav_hash
            || engine::fingerprint(&paths, &book, block).map_err(|_| "request_conflict")? != receipt.voice
            || engine::dictionary(&paths, &book).map_err(|_| "request_conflict")? != receipt.dictionary
        {
            return Err("request_conflict".into());
        }
        access.verify(state, headers)?;
        Ok(reply(&receipt.sample, revision))
    })
}
