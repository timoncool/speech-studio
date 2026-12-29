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

pub(crate) fn plan(
    book: &SpeechProject,
    input: scenes::ChapterInput<'_>,
    request: Request<'_>,
    resolve: Option<&Resolve<'_>>,
    verify: Option<&Verify<'_>>,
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
    if chapter.blocks.len() != input.blocks.len() || chapter.blocks.iter().zip(input.blocks)
        .any(|(block, line)| block.id != line.id || block.hidden == line.visible)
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
        for (block, line) in chapter.blocks.iter().zip(input.blocks) {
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
    for (block, line) in chapter.blocks.iter().zip(input.blocks).skip(start) {
        let Some(&role) = selected.get(&block.id) else { continue };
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
            role: line.role.clone(),
            binding: (!matches!(decision, Decision::Blocked { .. })).then(|| block.id.clone()),
            decision,
        });
    }
    Ok(result)
}

#[cfg(test)]
#[path = "chapter_batch_tests.rs"]
mod tests;
