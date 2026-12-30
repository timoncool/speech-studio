use super::*;
use crate::audio::media::acting_process::{content_digest, FlacError, TemporaryFlac};
use crate::speech::storage;
use std::io::{Read, Write};

pub(super) fn stage(
    audio: &TemporaryFlac, dir: &Path, guard: &dyn Fn() -> Result<(), String>,
) -> Result<(tempfile::NamedTempFile, blake3::Hash), String> {
    let check = || guard().map_err(FlacError::Cancelled);
    let held = crate::voices::RenderInput::open(audio.path())?;
    audio.verify_encoded(check).map_err(|e| e.to_string())?;
    let mut source = std::fs::File::open(audio.path()).map_err(|e| e.to_string())?;
    let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    let mut buffer = [0u8; 65536];
    loop {
        guard()?;
        let count = source.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 { break; }
        staged.write_all(&buffer[..count]).map_err(|e| e.to_string())?;
    }
    staged.as_file().sync_all().map_err(|e| e.to_string())?;
    let digest = content_digest(staged.path(), check).map_err(|e| e.to_string())?;
    if content_digest(audio.path(), check).map_err(|e| e.to_string())? != digest {
        return Err("candidate changed during copy".into());
    }
    audio.verify_encoded(check).map_err(|e| e.to_string())?;
    held.verify(audio.path())?;
    Ok((staged, digest))
}

pub(super) fn commit(
    staged: tempfile::NamedTempFile, path: &Path, digest: blake3::Hash,
    guard: &dyn Fn() -> Result<(), String>, save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    guard()?;
    staged.persist_noclobber(path).map_err(|e| e.error.to_string())?;
    let result = (|| {
        let held = crate::voices::RenderInput::open(path)?;
        let actual = content_digest(path, || guard().map_err(FlacError::Cancelled)).map_err(|e| e.to_string())?;
        if digest != actual { return Err("staged candidate changed".into()); }
        held.verify(path)?;
        guard()?;
        save()
    })();
    if let Err(error) = result {
        std::fs::remove_file(path).map_err(|e| format!("{error}; candidate cleanup: {e}"))?;
        return Err(error);
    }
    Ok(())
}

impl Inputs {
    pub(in crate::speech) fn bind_reviewed_qwen(
        &mut self, mode: pt::Requested, pcm: &[f32], rate: u32, text: Option<&str>,
    ) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        if !crate::engines::qwen_tts::is_engine(&self.engine) || self.voice_kind != pt::VoiceKind::Clone
            || self.reference.transition.source != pt::Source::Library || mode == pt::Requested::Auto
            || rate == 0 || pcm.is_empty() || pcm.len() as f64 / rate as f64 > self.limit
        {
            return Err("invalid reviewed reference".into());
        }
        // Capture owns the live generation guard. Only the PCM heard by the author,
        // never the ordinary clone's faded or rounded excerpt, may reach synthesis.
        let piece = self.reference.piece.as_mut().ok_or("missing library reference")?;
        let mut digest = Sha256::new();
        for sample in pcm { digest.update(sample.to_le_bytes()); }
        piece.audio = pt::AudioSlice {
            hash: digest.finalize().iter().map(|b| format!("{b:02x}")).collect(),
            format: "f32le".into(), from: 0, to: u32::try_from(pcm.len()).map_err(|e| e.to_string())?,
            sample_rate: rate,
        };
        piece.pcm = pcm.to_vec();
        piece.text = text.map(str::to_owned);
        let snap = &mut self.snapshot;
        snap.references = vec![piece.audio.hash.clone()];
        snap.reference_mode = mode;
        self.policy = self.reference.policy(&self.engine, self.voice_kind, Some(mode), &snap.language_plan)?;
        snap.settings_hash = hash(&(&snap.settings_hash, &self.policy))?;
        snap.proposed_key = hash(&(&snap.original_key, &snap.settings_hash, &snap.neighbors_hash,
            &snap.dictionary_hash, &snap.map_version, &snap.voice_fingerprint, &self.policy))?;
        self.identity = hash(&(&self.render_base, &*snap, &self.engine, &self.adapter_version,
            &self.voice_id, self.voice_kind, &self.policy, self.seed, &self.artifacts))?;
        Ok(())
    }

    pub(in crate::speech) fn recorded_plan(
        &self, book: &SpeechProject, rows: &[Row], mut fresh: pt::PerformancePlan,
        keys: &compile::Keys, number: u32,
    ) -> Result<pt::PerformancePlan, String> {
        self.verify_book(&self.paths, book, rows)?;
        let bid = &self.snapshot.block_id;
        let (entry, recorded) = book.acting_history(bid, number)?;
        let block = book.blocks().find(|b| &b.id == bid).ok_or("missing block")?;
        let take = block.takes.iter().find(|t| t.n == number).ok_or("missing candidate")?;
        if entry.evaluator_version != "candidate-qc-v1" || entry.qc != pt::Qc::Passed
            || !entry.reproducible || entry.seed != Some(self.seed.to_string()) || take.seed != self.seed
            || entry.render_key != keys.render_key || entry.target_key != keys.target_key
            || entry.recipe_hash != hash(&(recorded, self.seed, &keys.render_key, &keys.target_key))?
            || take.engine != self.adapter_version || take.voice != self.voice_id
            || take.text != block.text || take.direction != block.direction
            || take.spoken_text.as_ref() != Some(&request_words(&self.mapped.engine_text))
            || take.spoken_lang.as_ref() != Some(&self.snapshot.language_plan.speech_lang.effective)
            || take.fit_stretch != self.candidate.rate.unwrap_or(1.0)
        {
            return Err("changed candidate recipe".into());
        }
        // The neighbor digest includes the target block before publication. Keep
        // every other take, selection and scene row in the comparison.
        let mut before = book.clone();
        before.block_mut(bid).ok_or("missing block")?.takes.retain(|t| t.n != number);
        let target = before.blocks().find(|b| &b.id == bid).ok_or("missing block")?;
        fresh.snapshot.neighbors_hash = neighbors(&before, target, rows)?;
        // These envelope fields include the whole pre-publication document and
        // attempt number. The live document and applied sound keys were checked above.
        fresh.id = recorded.id.clone();
        fresh.snapshot.revision = recorded.snapshot.revision;
        fresh.snapshot.settings_hash = recorded.snapshot.settings_hash.clone();
        let snap = &mut fresh.snapshot;
        snap.proposed_key = hash(&(&snap.original_key, &snap.settings_hash, &snap.neighbors_hash,
            &snap.dictionary_hash, &snap.map_version, &snap.voice_fingerprint, &self.policy))?;
        if &fresh != recorded { return Err("changed performance context".into()); }
        Ok(recorded.clone())
    }
}

impl Attempt {
    pub(super) fn publish(&self, mut take: Take, audio: TemporaryFlac) -> Result<Value, String> {
        let input = &self.inputs;
        let paths = &input.paths;
        let snapshot = &input.snapshot;
        let pid = &snapshot.project_id;
        let dir = takes_dir(paths, pid);
        self.guard()?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let parent = paths.workspace.join(pid).canonicalize().map_err(|e| e.to_string())?;
        if dir.canonicalize().map_err(|e| e.to_string())? != parent.join("takes") {
            return Err("invalid takes directory".into());
        }
        let guard = || self.guard();
        let (staged, digest) = stage(&audio, &dir, &guard)?;
        take.bytes = staged.as_file().metadata().map_err(|e| e.to_string())?.len();
        take.file = format!("{}-{}.flac", sp::new_id(), digest.to_hex());
        let path = dir.join(&take.file);
        let number = take.n;
        let passed = take.qc.as_ref().ok_or("missing candidate QC")?.passed;
        let entry = pt::TakePerformance {
            block_id: snapshot.block_id.clone(), take: number, plan_id: self.plan.id.clone(),
            recipe_hash: hash(&(&self.plan, input.seed, &self.keys.render_key, &self.keys.target_key))?,
            seed: Some(take.seed.to_string()), render_key: self.keys.render_key.clone(),
            target_key: self.keys.target_key.clone(), alignment_id: None,
            evaluator_version: "candidate-qc-v1".into(), before: BTreeMap::new(), after: BTreeMap::new(),
            fit: None, reasons: self.plan.losses.clone(),
            qc: if passed { pt::Qc::Passed } else { pt::Qc::Failed }, reproducible: true,
        };
        self.current()?;
        storage::with_writer(&paths.workspace, pid, snapshot.revision, |book| {
            input.verify_book(paths, book, &self.rows)?;
            self.recognition.verify(&paths.repo_root, &paths.models_root, true)?;
            let mut updated = book.clone();
            let block = updated.chapters.iter_mut().flat_map(|c| &mut c.blocks)
                .find(|b| b.id == snapshot.block_id).ok_or("missing block")?;
            if number != last_attempt(block, 1)? { return Err("stale candidate number".into()); }
            block.takes.push(take);
            let doc = updated.performance.as_mut().ok_or("missing performance")?;
            doc.plans.get_or_insert_with(Vec::new).push(self.plan.clone());
            doc.takes.get_or_insert_with(Vec::new).push(entry);
            updated.validate_performance_pid(pid)?;
            let job = crate::jobs::current().ok_or("missing candidate job")?;
            commit(staged, &path, digest, &guard, || {
                let mut saved = None;
                job.commit_preview(|| {
                    saved = Some(storage::save_samples(&paths.workspace, pid, &updated, &[]));
                })?;
                saved.ok_or("missing candidate publication")?
            })
        })?;
        Ok(json!({ "take": number, "passed": passed }))
    }
}
