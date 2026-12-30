use super::{compile::Keys, scenes, types::*};
use crate::speech::SpeechProject;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, io::{Read, Seek}};

pub(crate) struct Request<'a> {
    pub revision: u64,
    pub chapter: &'a str,
    pub selected: &'a [(String, String)],
    pub resume: Option<&'a str>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Blocked {
    Hidden,
    Approved,
    Pinned,
    Incompatible,
    Unconfirmed,
    MissingContract,
    Unavailable,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Decision {
    Blocked { reason: Blocked },
    Current { take: u32, qc: Qc },
    Ready { losses: Vec<String>, cost: u32 },
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Line {
    pub id: String,
    pub role: String,
    pub binding: Option<String>,
    #[serde(flatten)]
    pub decision: Decision,
}

pub(crate) struct Quote {
    pub keys: Keys,
    pub losses: Vec<String>,
    pub cost: u32,
}

pub(crate) struct Attestation {
    pub flac: File,
    pub sha256: [u8; 32],
    pub qc: Qc,
}

type Resolve<'a> = dyn Fn(&BlockBinding, &[scenes::Row], Option<u64>) -> Result<Quote, Blocked> + 'a;
type Verify<'a> = dyn Fn(&TakePerformance) -> Result<Attestation, Blocked> + 'a;

impl Attestation {
    fn matches(&mut self) -> Result<bool, Blocked> {
        self.flac.rewind().map_err(|_| Blocked::Unavailable)?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 16384];
        let mut marker = [0; 4];
        self.flac.read_exact(&mut marker).map_err(|_| Blocked::Unavailable)?;
        if &marker != b"fLaC" {
            return Ok(false);
        }
        hash.update(marker);
        loop {
            let n = self.flac.read(&mut buffer).map_err(|_| Blocked::Unavailable)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        Ok(<[u8; 32]>::from(hash.finalize()) == self.sha256)
    }
}

pub(crate) fn editor_plan(
    book: &SpeechProject, revision: u64, chapter_id: &str, ids: &[String], resume: Option<&str>,
    editor: &crate::speech::acting_api::batch::Editor<'_>,
) -> Result<Vec<Line>, Status> {
    let chapter = book.chapters.iter().find(|c| c.id == chapter_id).ok_or(Status::Stale)?;
    let doc = book.performance.as_ref().ok_or(Status::Inapplicable)?;
    let roles = doc.characters.as_deref().ok_or(Status::Inapplicable)?;
    let mut selected = Vec::new();
    let mut blocks = Vec::new();
    let mut project_language = None;
    for (index, block) in chapter.blocks.iter().enumerate() {
        let mut matching = roles.iter().filter(|r| r.speaker == block.speaker);
        let role = matching.next().ok_or(Status::Inapplicable)?;
        if matching.next().is_some() { return Err(Status::Invalid); }
        if ids.contains(&block.id) {
            selected.push((block.id.clone(), role.id.clone()));
        }
        if block.hidden { continue; }
        let Some(binding) = doc.bindings.iter().flatten().find(|b| b.block_id == block.id) else { continue };
        let (Some(reading), Some(language)) = (&binding.reading, &binding.language_plan) else { continue };
        let key = format!("{}@{}", reading.selected.id, reading.selected.rev);
        let text = book.reading_revisions.get(&key).ok_or(Status::Stale)?;
        if language.speech_lang.source == LanguageSource::Project {
            project_language = Some(language.speech_lang.clone());
        }
        let focus = match binding.focus.as_deref() {
            None | Some([]) => None,
            Some([focus]) => Some(focus.clone()),
            _ => return Err(Status::Inapplicable),
        };
        blocks.push(scenes::Block {
            id: block.id.clone(), chapter: chapter.id.clone(), order: index.try_into().map_err(|_| Status::Invalid)?,
            visible: true, role: role.id.clone(), text: text.clone(), reading: reading.clone(),
            language: language.clone(), permitted: editor.permitted(block, language, text)?,
            manual: None, tempo: None, carry_from_previous_scene: false, focus, review: None,
        });
    }
    if selected.len() != ids.len() { return Err(Status::Stale); }
    let input = scenes::ChapterInput {
        id: chapter_id, revision, roles, project_language: project_language.as_ref(), blocks: &blocks,
    };
    let request = Request { revision, chapter: chapter_id, selected: &selected, resume };
    let resolve = |binding: &BlockBinding, rows: &[scenes::Row], seed| editor.resolve(binding, rows, seed);
    let verify = |entry: &TakePerformance| editor.verify(entry);
    if blocks.len() == chapter.blocks.len() {
        plan(book, input, request, Some(&resolve), Some(&verify))
    } else {
        review(book, input, request, Some(&resolve), Some(&verify), true)
    }
}

pub(crate) fn plan(
    book: &SpeechProject, input: scenes::ChapterInput<'_>, request: Request<'_>,
    resolve: Option<&Resolve<'_>>, verify: Option<&Verify<'_>>,
) -> Result<Vec<Line>, Status> {
    review(book, input, request, resolve, verify, false)
}

fn review(
    book: &SpeechProject,
    input: scenes::ChapterInput<'_>,
    request: Request<'_>,
    resolve: Option<&Resolve<'_>>,
    verify: Option<&Verify<'_>>,
    sparse: bool,
) -> Result<Vec<Line>, Status> {
    use Status::{Invalid, Stale};
    if !(1..=256).contains(&request.selected.len()) || request.chapter.trim().is_empty() {
        return Err(Invalid);
    }
    let mut selected = BTreeMap::new();
    for (id, role) in request.selected {
        if id.trim().is_empty() || role.trim().is_empty() || selected.insert(id, role).is_some() {
            return Err(Invalid);
        }
    }
    if request.revision != input.revision || request.chapter != input.id {
        return Err(Stale);
    }
    let chapter = book.chapters.iter().find(|c| c.id == input.id).ok_or(Stale)?;
    if !sparse && (chapter.blocks.len() != input.blocks.len() || chapter.blocks.iter().zip(input.blocks)
        .any(|(block, line)| block.id != line.id || block.hidden == line.visible))
        || chapter.blocks.iter().filter(|b| selected.contains_key(&b.id)).count() != selected.len()
    {
        return Err(Stale);
    }
    let start = match request.resume {
        Some(id) => chapter.blocks.iter().position(|b| b.id == id && !b.hidden).ok_or(Stale)?,
        None => 0,
    };
    let doc = book.performance.as_ref();
    let roles = doc.and_then(|d| d.characters.as_deref());
    if roles.is_some_and(|roles| roles != input.roles) {
        return Err(Stale);
    }
    if let Some(roles) = roles {
        for (index, line) in input.blocks.iter().enumerate() {
            let block = chapter.blocks.get(if sparse { line.order as usize } else { index }).ok_or(Stale)?;
            if block.id != line.id || block.hidden == line.visible { return Err(Stale); }
            if !roles.iter().any(|r| r.id == line.role && r.speaker == block.speaker) {
                return Err(Stale);
            }
        }
    }
    let scenes: Vec<_> = doc.into_iter().flat_map(|d| d.scenes.iter().flatten())
        .filter(|s| s.chapter == input.id).cloned().collect();
    if scenes.iter().any(|s| s.origin == Origin::Proposed
        || s.changes.iter().any(|change| change.origin == Origin::Proposed))
    {
        return Err(Status::Inapplicable);
    }
    let preview = scenes::preview(input, &scenes)?;
    let mut result = Vec::new();
    let lines: BTreeMap<_, _> = input.blocks.iter().map(|line| (&line.id, line)).collect();
    for block in chapter.blocks.iter().skip(start) {
        let Some(&role) = selected.get(&block.id) else { continue };
        let line = lines.get(&block.id);
        let decide = || -> Result<Decision, Blocked> {
            if block.hidden {
                return Err(Blocked::Hidden);
            }
            if block.review == "approved" || block.approved_take.is_some() {
                return Err(Blocked::Approved);
            }
            if block.pinned.is_some() {
                return Err(Blocked::Pinned);
            }
            let doc = doc.ok_or(Blocked::MissingContract)?;
            let line = line.ok_or(Blocked::MissingContract)?;
            roles.ok_or(Blocked::MissingContract)?;
            let engine = book.engine_of(block);
            if line.role != *role
                || preview.rows.iter().any(|r| r.block == block.id && r.conflict)
                || crate::engines::is_cloud(engine)
                || crate::engines::get(engine).is_none_or(|manifest|
                    !crate::engines::supports(&manifest, &line.language.speech_lang.effective))
            {
                return Err(Blocked::Incompatible);
            }
            let binding = doc.bindings.iter().flatten().find(|b| b.block_id == block.id)
                .ok_or(Blocked::MissingContract)?;
            let reading = &line.reading;
            let revision = &reading.selected;
            if binding.mode == Mode::Off || !reading.approved
                || binding.reading.as_ref() != Some(reading)
                || binding.language_plan.as_ref() != Some(&line.language)
                || reading.original.id != block.id || reading.original.digest != digest(&block.text)
                || book.reading_revisions.get(&format!("{}@{}", revision.id, revision.rev)) != Some(&line.text)
            {
                return Err(Blocked::Unconfirmed);
            }
            if let Some(reference) = &binding.sample {
                let sample = doc.samples.iter().flatten().find(|s| s.id == reference.id)
                    .ok_or(Blocked::Unavailable)?;
                if sample.storage == Storage::Session || !sample.consent
                    || sample.availability != Availability::Available || sample.purpose != reference.purpose
                    || sample.check().is_err()
                {
                    return Err(Blocked::Incompatible);
                }
            }
            let resolve = resolve.ok_or(Blocked::MissingContract)?;
            if let Some(entry) = doc.takes.iter().flatten()
                .find(|t| t.block_id == block.id && Some(t.take) == block.active)
            {
                let take = block.takes.iter().find(|t| t.n == entry.take).ok_or(Blocked::Unavailable)?;
                let seed = entry.seed.as_deref().ok_or(Blocked::Unavailable)?
                    .parse::<u64>().map_err(|_| Blocked::Incompatible)?;
                if seed != take.seed {
                    return Err(Blocked::Incompatible);
                }
                let saved = resolve(binding, &preview.rows, Some(seed))?;
                if saved.keys.render_key == entry.render_key && saved.keys.target_key == entry.target_key {
                    let mut evidence = verify.ok_or(Blocked::MissingContract)?(entry)?;
                    if evidence.matches()? {
                        return Ok(Decision::Current { take: entry.take, qc: evidence.qc });
                    }
                }
            }
            let quote = resolve(binding, &preview.rows, None)?;
            Ok(Decision::Ready { losses: quote.losses, cost: quote.cost })
        };
        let decision = decide().unwrap_or_else(|reason| Decision::Blocked { reason });
        result.push(Line {
            id: block.id.clone(),
            role: line.map_or_else(|| role.clone(), |line| line.role.clone()),
            binding: (!matches!(decision, Decision::Blocked { .. })).then(|| block.id.clone()),
            decision,
        });
    }
    Ok(result)
}

#[cfg(test)]
#[path = "chapter_batch_tests.rs"]
mod tests;
