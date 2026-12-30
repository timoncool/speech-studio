use super::{capture::Access, lease::Ticket, plans::Recipe, AppState, HeaderMap, Value};
use crate::audio::{media::acting_process as codec, qc, wavio};
use crate::performance::types::Qc;
use crate::speech::{acting::raw_take::Reader, api, jobs, project::Take, storage, SpeechPaths, SpeechProject};
use crate::voices::RenderInput;

pub(super) struct Published {
    recipe: Recipe,
    pub number: u32,
    document: blake3::Hash,
    modified: std::time::SystemTime,
    passed: bool,
}

pub(super) struct Checked {
    pub held: RenderInput,
    pub wav: Option<Vec<u8>>,
}

fn document(book: &SpeechProject) -> Result<blake3::Hash, String> {
    let mut value = serde_json::to_value(book).map_err(|e| e.to_string())?;
    value.sort_all_objects();
    Ok(blake3::hash(&serde_json::to_vec(&value).map_err(|e| e.to_string())?))
}

fn evidence(take: &Take, strictness: &str) -> Result<(), String> {
    let check = take.qc.as_ref().ok_or("missing observations")?;
    let spoken = take.spoken_text.as_deref().ok_or("missing transcript")?;
    let lang = take.spoken_lang.as_deref().ok_or("missing language")?;
    if !check.text_checked || !check.ok() || !take.flawed.is_empty() || check.heard.trim().is_empty()
        || check.timed.is_empty() || check.notes.iter().any(|note| note == "listen")
        || check.timed.iter().any(|(word, start, end)| word.trim().is_empty()
            || !start.is_finite() || !end.is_finite() || *start < 0.0 || end <= start || *end > take.duration)
        || check.timed.windows(2).any(|pair| pair[1].1 < pair[0].1)
    {
        return Err("invalid observations".into());
    }
    let said_lang = crate::text::prep::block_lang(&take.text, lang);
    let (expected, heard) = qc::said_alike(spoken, &check.heard, &said_lang)?;
    let replay = qc::check(&expected, &heard, strictness, lang);
    if !replay.passed || replay.words == 0 || replay.words != check.words || replay.wer != check.wer
        || replay.inserted != check.inserted || replay.deleted != check.deleted
        || replay.substituted != check.substituted
    {
        return Err("inconsistent observations".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn passed_bit_cannot_replace_observations() {
    let mut take = Take {
        text: "hello".into(), spoken_text: Some("hello".into()), spoken_lang: Some("en".into()),
        duration: 1.0, ..Default::default()
    };
    assert!(evidence(&take, "normal").is_err());
    take.qc = Some(qc::check("hello", "hello", "normal", "en"));
    assert!(evidence(&take, "normal").is_err());
    take.qc.as_mut().unwrap().timed.push(("hello".into(), 0.1, 0.9));
    evidence(&take, "normal").unwrap();
    take.qc.as_mut().unwrap().heard = "other".into();
    assert!(evidence(&take, "normal").is_err());
    take.qc.as_mut().unwrap().heard = "hello".into();
    take.duration = 0.8;
    assert!(evidence(&take, "normal").is_err());
}

impl Published {
    pub(super) fn capture(paths: &SpeechPaths, recipe: Recipe, result: &Value) -> Result<Self, String> {
        let number = u32::try_from(result["take"].as_u64().ok_or("missing take")?).map_err(|e| e.to_string())?;
        let passed = result["passed"].as_bool().ok_or("missing verdict")?;
        let snapshot = &recipe.plan.snapshot;
        let revision = snapshot.revision.checked_add(1).ok_or("revision overflow")?;
        let book = jobs::acting::read_book(paths, &snapshot.project_id, revision)?;
        Self::from_book(paths, recipe, &book, number, passed)
    }

    pub(super) fn from_book(
        paths: &SpeechPaths, recipe: Recipe, book: &SpeechProject, number: u32, passed: bool,
    ) -> Result<Self, String> {
        let snapshot = &recipe.plan.snapshot;
        let take = book.blocks().find(|block| block.id == snapshot.block_id)
            .and_then(|block| block.takes.iter().find(|take| take.n == number))
            .filter(|take| crate::speech::project::recording_file(&take.file)).ok_or("missing audio")?;
        let path = jobs::takes_dir(paths, &snapshot.project_id).join(&take.file);
        let modified = path.symlink_metadata().and_then(|meta| meta.modified()).map_err(|e| e.to_string())?;
        let published = Self { number, passed, document: document(book)?, modified, recipe };
        published.take(book)?;
        Ok(published)
    }

    pub(super) fn block(&self) -> &str {
        &self.recipe.plan.snapshot.block_id
    }

    fn take<'a>(&self, book: &'a SpeechProject) -> Result<&'a Take, String> {
        let (entry, plan) = book.acting_history(self.block(), self.number)?;
        let block = book.blocks().find(|b| b.id == self.block()).ok_or("missing block")?;
        let take = block.takes.iter().find(|t| t.n == self.number).ok_or("missing take")?;
        if document(book)? != self.document || plan != &self.recipe.plan
            || entry.render_key != self.recipe.keys.render_key || entry.target_key != self.recipe.keys.target_key
            || entry.reasons != plan.losses || take.key != entry.render_key || take.source != "managed"
            || take.cut.is_some() || !crate::speech::project::recording_file(&take.file)
            || block.active != plan.snapshot.selected.active || block.active == Some(self.number)
        {
            return Err("changed candidate".into());
        }
        Ok(take)
    }

    pub(super) fn inspect(
        &self, state: &AppState, headers: &HeaderMap, access: &Access, revision: u64, cut: Option<[usize; 2]>,
    ) -> Result<Checked, String> {
        access.check_block(state, headers, None)?;
        let paths = api::paths(state);
        let (pid, _) = access.target();
        let book = jobs::acting::read_book(&paths, pid, revision)?;
        let take = self.take(&book)?;
        let path = jobs::takes_dir(&paths, pid).join(&take.file);
        let held = RenderInput::open(&path)?;
        let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() != take.bytes
            || metadata.modified().map_err(|e| e.to_string())? != self.modified
        {
            return Err("changed candidate file".into());
        }
        let digest = codec::content_digest(&path, || {
            access.verify(state, headers).map_err(codec::FlacError::Cancelled)
        }).map_err(|e| e.to_string())?;
        let (rate, channels, bits, frames) = codec::streaminfo(&path).map_err(|e| e.to_string())?;
        if !take.file.ends_with(&format!("-{}.flac", digest.to_hex()))
            || rate != jobs::SR || channels != 1 || bits != 24
            || frames != (take.duration * rate as f64).round() as u64
        {
            return Err("changed audio".into());
        }
        let reader = Reader { state, headers, access, cancelled: &crate::jobs::cancelled };
        let native = reader.take(self.number, cut.unwrap_or([0, frames as usize]))?;
        let wav = if cut.is_some() {
            Some(wavio::encode_wav(&native.pcm, native.rate as i32, 1))
        } else {
            if !self.passed || !book.resolved_takes().any(|(entry, managed)| managed
                && entry.block_id == self.block() && entry.take == self.number && entry.qc == Qc::Passed)
            {
                return Err("candidate not verified".into());
            }
            evidence(take, &book.settings.qc.strictness)?;
            self.recipe.current(state, headers, access, &book, revision).map_err(|_| "stale inputs")?;
            None
        };
        held.verify(&path)?;
        access.check_block(state, headers, None)?;
        Ok(Checked { held, wav })
    }

    pub(super) fn accept(
        &self, state: &AppState, revision: u64, ticket: Ticket, held: RenderInput,
    ) -> Result<(), String> {
        let pid = &self.recipe.plan.snapshot.project_id;
        storage::with_writer(&state.workspace, pid, revision, |book| {
            let take = self.take(book)?;
            let path = jobs::takes_dir(&api::paths(state), pid).join(&take.file);
            let mut updated = book.clone();
            let block = updated.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks)
                .find(|b| b.id == self.block()).ok_or("missing block")?;
            block.active = Some(self.number);
            block.error = None;
            updated.validate_performance_pid(pid)?;
            ticket.commit_locked(state, || {
                held.verify(&path)?;
                storage::save_samples(&state.workspace, pid, &updated, &[])
            })
        })
    }
}
