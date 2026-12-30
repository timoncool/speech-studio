use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::drama_ipa::{Input, Mode, Permit};
use super::drama_ipa_provenance::{audio, binding, digest};
use super::project::{recording_file, Block, SpeechProject, Take};
use super::{jobs, SpeechPaths};
use crate::engines::{models::DRAMA_TTS, tts_host};

const INVALID: &str = "drama_receipt_invalid";
const SCHEMA: &str = "drama-ru-fixture/2";

#[derive(Clone, Debug, PartialEq)]
struct Pending {
    models: PathBuf,
    voices: PathBuf,
    takes: PathBuf,
    build: tts_host::FixtureBuild,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    schema: String,
    pid: String,
    binding: String,
    mode: Mode,
    id: String,
    source_sha256: String,
    wire: String,
    wire_sha256: String,
    expected_effective_text: String,
    dll_sha256: String,
    dll_version: String,
    model_generation: String,
    reference_sha256: String,
    transcript_sha256: String,
    voice_revision: String,
    seed: u64,
    delivery: String,
    effective_text: Option<String>,
    quality: Option<String>,
    audio_sha256: String,
    checksum: String,
    #[serde(skip)]
    pending: Option<Pending>,
}

impl Receipt {
    pub(super) fn sent(
        p: &SpeechPaths, pid: &str, book: &SpeechProject, b: &Block, permit: &Permit, req: &tts_host::Request,
    ) -> Result<Self, String> {
        permit.check_request(req)?;
        let input = permit.input();
        Ok(Self {
            schema: SCHEMA.into(), pid: pid.into(), binding: binding(pid, book, b)?,
            mode: input.mode, id: input.id.into(), source_sha256: digest(input.source),
            wire: req.text.into(), wire_sha256: digest(req.text),
            expected_effective_text: input.expected(),
            dll_sha256: permit.build().digest.clone(), dll_version: permit.build().version.clone(),
            model_generation: permit.build().model_generation.clone(),
            reference_sha256: audio(req.ref_wav.ok_or(INVALID)?)?,
            transcript_sha256: digest(req.ref_text.ok_or(INVALID)?),
            voice_revision: permit.voice_revision.clone(), seed: req.params.seed,
            delivery: "sent".into(), effective_text: None, quality: None,
            audio_sha256: String::new(), checksum: String::new(),
            pending: Some(Pending {
                models: p.models_root.clone(), voices: p.voices_dir.clone(),
                takes: jobs::takes_dir(p, pid), build: permit.build().clone(),
            }),
        })
    }

    fn checksum(&self, key: &str, file: &str) -> Result<String, String> {
        let mut payload = self.clone();
        payload.checksum.clear();
        serde_json::to_vec(&(payload, key, file)).map(digest).map_err(|e| e.to_string())
    }
}

// The queue assigns the final name and key only inside the locked publication.
pub(super) fn publish(book: &mut SpeechProject) -> Result<(), String> {
    if book.settings.drama_ipa_mode.is_none() { return Ok(()); }
    for b in book.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        for take in &mut b.takes {
            let receipt = take.drama_ipa_receipt.as_mut().ok_or(INVALID)?;
            let Some(pending) = receipt.pending.take() else { continue };
            if !recording_file(&take.file) || pending.build != tts_host::fixture_build(&pending.models, receipt.mode)?
                || crate::voices::VoiceGeneration::read(&pending.voices, &take.voice)?
                    .is_none_or(|v| v.signature() != receipt.voice_revision)
            {
                return Err(INVALID.into());
            }
            receipt.audio_sha256 = audio(&pending.takes.join(&take.file))?;
            receipt.checksum = receipt.checksum(&take.key, &take.file)?;
        }
    }
    Ok(())
}

pub(super) fn verify(book: &SpeechProject, b: &Block, take: &Take) -> Result<(), String> {
    let r = take.drama_ipa_receipt.as_ref().ok_or(INVALID)?;
    let input = Input::for_block(book, b)?;
    if r.schema != SCHEMA || r.mode != input.mode || r.id != input.id
        || r.binding != binding(&r.pid, book, b)? || r.source_sha256 != digest(input.source)
        || r.wire != input.engine_text || r.wire_sha256 != digest(&r.wire)
        || r.expected_effective_text != input.expected() || r.delivery != "sent"
        || r.effective_text.is_some() || r.quality.is_some() || r.pending.is_some()
        || r.seed != take.seed || r.seed != book.settings.params.seed || take.engine != DRAMA_TTS
        || take.text != input.source || take.spoken_text.as_deref() != Some(input.source)
        || book.settings.voice.as_deref() != Some(&take.voice) || take.n != 1
        || take.file != format!("{}-1.flac", b.id) || !recording_file(&take.file) || take.cut.is_some()
        || r.checksum != r.checksum(&take.key, &take.file)?
    {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) fn reopen(p: &SpeechPaths, pid: &str, book: &SpeechProject) -> Result<(), String> {
    super::drama_ipa::validate(book)?;
    if book.settings.drama_ipa_mode.is_some() {
        for take in book.blocks().flat_map(|b| &b.takes) {
            let receipt = take.drama_ipa_receipt.as_ref().ok_or(INVALID)?;
            if receipt.pid != pid || audio(&jobs::takes_dir(p, pid).join(&take.file))? != receipt.audio_sha256 {
                return Err(INVALID.into());
            }
        }
    }
    Ok(())
}
