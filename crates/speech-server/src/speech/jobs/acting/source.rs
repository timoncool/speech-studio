use super::*;
use crate::voices::{RenderInput, VoiceGeneration};
use pt::{LinkMode, Source};

pub(super) enum Choice<'a> {
    Previous(LinkMode, &'a Block, &'a Take),
    Own(&'a sp::OwnRef),
    Library,
}

pub(super) fn choose<'a>(
    book: &'a SpeechProject, block: &'a Block, explicit: Option<&pt::MatchPrevious>, limit: f64,
) -> Result<Choice<'a>, String> {
    let engine = book.engine_of(block);
    if explicit.is_some() || block.match_previous.is_some() {
        let previous = alignment::match_previous(book, block)?;
        if explicit.is_some_and(|link| link.block != previous.source.id || link.take != previous.take.n)
            || previous.take.duration > limit + 0.5
        {
            return Err("stale previous take".into());
        }
        let mode = if explicit.is_some() { LinkMode::Explicit } else { LinkMode::Live };
        return Ok(Choice::Previous(mode, previous.source, previous.take));
    }
    if render_preset(book, block).is_none() {
        if let Some(reference) = &block.own_ref {
            if !sp::recording_file(&reference.file) { return Err("invalid own reference".into()); }
            return Ok(Choice::Own(reference));
        }
        if crate::engines::get(engine).is_some_and(|m| m.continuation) {
            if let Some((source, take)) = sp::continuation_source(book, block)
                .filter(|(_, t)| t.duration > 0.5 && t.duration <= limit + 0.5)
            {
                return Ok(Choice::Previous(LinkMode::Automatic, source, take));
            }
        }
    }
    Ok(Choice::Library)
}

#[derive(serde::Deserialize)]
struct Receipt {
    first: u32,
    frames: u32,
    rate: u32,
    tag: String,
}

pub(in crate::speech) struct Piece {
    pub audio: pt::AudioSlice,
    pub pcm: Vec<f32>,
    pub text: Option<String>,
}

impl Piece {
    fn read(path: &Path, text: Option<String>, revision: Option<&str>) -> Result<Self, String> {
        let guard = RenderInput::open(path)?;
        let (pcm, rate) = crate::audio::wavio::read_mono_f32(path)?;
        crate::performance::features::admit_native_pcm(&pcm).map_err(|e| format!("{e:?}"))?;
        let frames = u32::try_from(pcm.len()).map_err(|e| e.to_string())?;
        let mut first = 0;
        if let Some(expected) = revision {
            let dir = path.parent().ok_or("missing piece directory")?;
            let key = dir.file_name().and_then(|s| s.to_str()).ok_or("missing piece key")?;
            let ready = dir.join("ready.json");
            let receipt = RenderInput::open(&ready)?;
            let info: Receipt = serde_json::from_reader(receipt.file()).map_err(|e| e.to_string())?;
            let bytes = serde_json::to_vec(&(key, info.first, frames, rate, expected, &text))
                .map_err(|e| e.to_string())?;
            if info.frames != frames || info.rate != rate || info.tag != blake3::hash(&bytes).to_hex().as_str()
                || path.file_stem().and_then(|s| s.to_str()) != Some(info.tag.as_str())
                || crate::voices::audio_revision(path)? != expected
            {
                return Err("stale reference receipt".into());
            }
            receipt.verify(&ready)?;
            first = info.first;
        }
        guard.verify(path)?;
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        for sample in &pcm { digest.update(sample.to_le_bytes()); }
        let audio = pt::AudioSlice {
            hash: digest.finalize().iter().map(|b| format!("{b:02x}")).collect(),
            format: "f32le".into(), from: first, to: first.checked_add(frames).ok_or("invalid interval")?,
            sample_rate: rate,
        };
        Ok(Self { audio, pcm, text })
    }
}

pub(super) struct Reference {
    pub piece: Option<Piece>,
    pub transition: pt::TransitionSnapshot,
    pub fingerprint: String,
    generation: Option<VoiceGeneration>,
    recording: Option<(PathBuf, String)>,
}

impl Reference {
    pub fn policy(
        &mut self, engine: &str, kind: pt::VoiceKind, request: Option<pt::Requested>,
        language: &pt::LanguagePlan,
    ) -> Result<Option<pt::ReferencePolicy>, String> {
        let text = self.piece.as_ref().and_then(|p| p.text.as_deref());
        let Some(sent) = pt::prepare_reference(engine, kind, request, text)
            .map_err(|e| format!("{e:?}"))? else { return Ok(None) };
        let piece = self.piece.as_ref().ok_or("missing piece")?;
        let policy = pt::ReferencePolicy {
            requested: request.unwrap_or(pt::Requested::Auto), effective: sent.effective,
            source: self.transition.source, audio: piece.audio.clone(),
            voice_ref_lang: language.voice_ref_lang.as_ref().ok_or("missing voice language")?.effective.clone(),
            speech_lang: language.speech_lang.effective.clone(), transcript_hash: sent.ref_text.map(pt::digest),
        };
        policy.check(&sent, &piece.audio).map_err(|e| format!("{e:?}"))?;
        if policy.effective == pt::Effective::XVectorOnly {
            self.piece.as_mut().ok_or("missing piece")?.text = None;
        }
        Ok(Some(policy))
    }

    pub fn verify(&self, paths: &SpeechPaths) -> Result<(), String> {
        if let Some(voice) = &self.generation { voice.verify(&paths.voices_dir)?; }
        if let Some((path, revision)) = &self.recording {
            let dir = path.parent().ok_or("missing reference directory")?;
            let file = path.file_name().and_then(|s| s.to_str()).ok_or("missing reference")?;
            if crate::voices::audio_revision(&recording_path(dir, file)?)? != *revision {
                return Err("stale recording".into());
            }
        }
        Ok(())
    }

    pub fn capture(
        paths: &SpeechPaths, pid: &str, book: &SpeechProject, block: &Block, voice: &str,
        explicit: Option<&pt::MatchPrevious>, rows: &[Row], turn: u32, limit: f64, tag: &str,
    ) -> Result<Self, String> {
        let mut transition = pt::TransitionSnapshot {
            mode: LinkMode::Off, source: Source::Library, previous: None,
            style_source: None, unavailable: None,
        };
        let mut recording = None;
        let mut generation = None;
        let mut signature = None;
        let piece = match choose(book, block, explicit, limit)? {
            Choice::Library if render_preset(book, block).is_some() => None,
            Choice::Library => {
                let input = VoiceGeneration::read(&paths.voices_dir, voice)?.ok_or("missing voice")?;
                let selected = input.render(&paths.voices_dir, voice, limit, turn)?;
                let (path, text) = selected.piece();
                let piece = Piece::read(&path, text, Some(selected.piece_revision()))?;
                selected.verify(voice)?;
                signature = Some(input.signature());
                generation = Some(input);
                Some(piece)
            }
            Choice::Own(reference) => {
                transition.source = Source::OwnRef;
                let dir = paths.workspace.join(pid);
                let path = recording_path(&dir.join("refs"), &reference.file)?;
                let guard = RenderInput::open(&path)?;
                let revision = crate::voices::audio_revision(&path)?;
                let selected = own_reference(&dir, reference, limit)?;
                let piece = Piece::read(&selected.path, selected.text.clone(), None)?;
                guard.verify(&path)?;
                recording = Some((path, revision));
                Some(piece)
            }
            Choice::Previous(mode, source, take) => {
                let (history, plan) = book.acting_history(&source.id, take.n)?;
                let current = context(book, block, rows)?;
                let prior = context(book, source, rows)?;
                if !sp::active_approved(source) || source.approved_take != Some(take.n) || source.approved_take_inferred
                    || matches!(take.source.as_str(), "private" | "own" | "recording")
                    || take.pending_recording.is_some() || take.fit_over || take.cut.is_some()
                    || !take.flawed.is_empty() || take.qc.as_ref().is_some_and(|qc| !qc.ok())
                    || history.qc != pt::Qc::Passed || !history.reproducible
                    || !book.resolved_takes().any(|(entry, managed)| managed && entry == history)
                    || plan.snapshot.project_id != pid || take.engine != tag || plan.engine != book.engine_of(block)
                    || book.engine_of(source) != plan.engine || plan.voice_kind != pt::VoiceKind::Clone
                    || plan.voice_id != voice || book.voice_of(source) != book.voice_of(block)
                    || prior.scene != current.scene
                    || prior.role.id != current.role.id || prior.mood != current.mood || prior.style != current.style
                    || prior.language.speech_lang.effective != current.language.speech_lang.effective
                    || prior.language.profile != current.language.profile || prior.language != &plan.snapshot.language_plan
                    || prior.reading != &plan.snapshot.reading || source.direction != block.direction
                    || book.params_of(source).model_profile != book.params_of(block).model_profile
                {
                    return Err("incompatible previous performance".into());
                }
                if plan.snapshot.transition.source == Source::Library && plan.voice_kind == pt::VoiceKind::Clone {
                    let input = VoiceGeneration::read(&paths.voices_dir, voice)?.ok_or("missing previous voice")?;
                    if hash(&(voice, input.signature()))? != plan.snapshot.voice_fingerprint {
                        return Err("previous voice changed".into());
                    }
                    generation = Some(input);
                }
                let dir = takes_dir(paths, pid);
                let path = recording_path(&dir, &take.file)?;
                let guard = RenderInput::open(&path)?;
                if take.bytes != 0 && guard.file().metadata().map_err(|e| e.to_string())?.len() != take.bytes {
                    return Err("stale take size".into());
                }
                let revision = crate::voices::audio_revision(&path)?;
                let text = take.spoken_text.as_deref().ok_or("missing previous transcript")?;
                let selected = continuation_ref(&dir, take, text)?;
                let piece = Piece::read(&selected.path, selected.text.clone(), None)?;
                alignment::verify_samples(&piece.pcm, piece.audio.sample_rate, take.duration)?;
                guard.verify(&path)?;
                recording = Some((path, revision));
                transition.mode = mode;
                transition.source = if mode == LinkMode::Automatic { Source::Continuation } else { Source::MatchPrevious };
                transition.previous = Some(pt::FrozenTake {
                    block: source.id.clone(), take: take.n, audio: piece.audio.clone(),
                    recipe_hash: history.recipe_hash.clone(), voice_fingerprint: plan.snapshot.voice_fingerprint.clone(),
                    speech_lang: prior.language.speech_lang.effective.clone(), profile: prior.language.profile.id.clone(),
                    character_id: prior.role.id.clone(), scene_id: prior.scene.cloned(),
                    mood_id: prior.mood.cloned(), style_rev: prior.style.cloned(),
                });
                Some(piece)
            }
        };
        let fingerprint = match (&transition.previous, signature) {
            (Some(previous), _) => previous.voice_fingerprint.clone(),
            (_, Some(signature)) => hash(&(voice, signature))?,
            _ => hash(&(voice, recording.as_ref().map(|r| &r.1)))?,
        };
        Ok(Self { piece, transition, fingerprint, generation, recording })
    }
}
