use super::*;
use crate::performance::types::{Availability, PerformanceSample, Qc, Storage};
use crate::speech::storage;
use crate::speech::jobs::acting::target_rhythm;
use std::{fs, path::Path};

pub(super) const LIMIT: u64 = 128 << 20;

pub(super) fn conflict() -> String {
    format!("{}: performance package selection changed", crate::app::PROJECT_CHANGED)
}

pub(super) fn charge(left: &mut u64, size: u64) -> Result<(), String> {
    *left = left.checked_sub(size).ok_or("private recordings exceed 128 MiB")?;
    Ok(())
}

fn path(sample: &PerformanceSample) -> String {
    format!("performance/{}.wav", sha(sample.id.as_bytes()))
}

fn samples(book: &SpeechProject) -> impl Iterator<Item = &PerformanceSample> {
    book.performance.iter().flat_map(|doc| doc.samples.iter().flatten())
}

fn chosen(selected: Option<&BTreeSet<String>>, sample: &PerformanceSample) -> bool {
    selected.is_some_and(|ids| ids.contains(&sample.id))
}

pub(super) fn attachments(
    book: &SpeechProject, selected: Option<&BTreeSet<String>>,
) -> Result<BTreeSet<String>, String> {
    let mut files = BTreeSet::new();
    let mut assets = BTreeSet::new();
    let mut count = 0;
    for sample in samples(book) {
        storage::check_sample_id(&sample.id)?;
        if sample.storage == Storage::Session {
            return Err("session sample in package".into());
        }
        if sample.availability == Availability::Available {
            storage::check_sample_metadata(sample)?;
            if !files.insert(path(sample)) || !assets.insert(sample.asset_id.as_ref().unwrap().to_ascii_lowercase()) {
                return Err("duplicate sample asset".into());
            }
            if chosen(selected, sample) { count += 1; }
        }
    }
    if selected.is_some_and(|ids| ids.len() != count) { return Err(conflict()); }
    Ok(files)
}

fn redact(book: &mut SpeechProject, selected: Option<&BTreeSet<String>>) -> Result<(), String> {
    let Some(doc) = &mut book.performance else { return Ok(()) };
    let mut absent = BTreeSet::new();
    for sample in doc.samples.iter_mut().flatten() {
        storage::check_sample_id(&sample.id)?;
        if sample.storage == Storage::Session { return Err("session sample in project".into()); }
        sample.consent = false;
        sample.quality.clear();
        if chosen(selected, sample) {
            sample.asset_id = Some(sha(sample.id.as_bytes()));
        } else {
            absent.insert(&sample.id);
            sample.asset_id = None;
            sample.transcript = None;
            if sample.availability == Availability::Available {
                sample.availability = Availability::Detached;
            }
        }
    }
    let affected: BTreeSet<_> = doc.plans.iter().flatten().filter(|plan| {
        plan.sample.as_ref().is_some_and(|s| absent.contains(&s.id))
            || plan.snapshot.transition.style_source.as_ref().is_some_and(|id| absent.contains(id))
            || plan.conversion.as_ref().is_some_and(|vc| absent.contains(&vc.sample_id))
    }).map(|p| &p.id).collect();
    for take in doc.takes.iter_mut().flatten().filter(|t| affected.contains(&t.plan_id)) {
        take.qc = Qc::Unavailable;
        take.reproducible = false;
    }
    Ok(())
}

pub(super) fn target_observations(
    book: &mut SpeechProject, files: &[(String, Vec<u8>)],
) -> Result<(), String> {
    let Some(doc) = &mut book.performance else { return Ok(()) };
    for entry in doc.takes.iter_mut().flatten().filter(|entry| entry.evaluator_version == target_rhythm::VERSION) {
        let take = book.chapters.iter().flat_map(|chapter| &chapter.blocks)
            .find(|block| block.id == entry.block_id)
            .and_then(|block| block.takes.iter().find(|take| take.n == entry.take))
            .ok_or("missing target take")?;
        let path = format!("audio/{}", take.file);
        let (_, bytes) = files.iter().find(|(name, _)| *name == path).ok_or("missing target audio")?;
        let digest = blake3::hash(bytes);
        if !take.file.ends_with(&format!("-{}.flac", digest.to_hex())) || take.key != entry.render_key {
            return Err(t!("speechproj-asset-damaged", path = path));
        }
        if take.cut.is_some() || !take.qc.as_ref().is_some_and(|qc| qc.ok() && !qc.timed.is_empty()) {
            entry.after.clear();
        }
        entry.before.clear();
        entry.after.retain(|key, _| matches!(key.as_str(),
            "target_after" | "sample_rate" | "added_frames" | "insert_at" | "final_from" | "final_to"));
        entry.reproducible = false;
    }
    Ok(())
}

pub(super) fn export(
    root: &Path, book: &mut SpeechProject, audio: bool, selected: Option<&BTreeSet<String>>,
    files: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    book.validate_performance()?;
    // Redaction detaches the source and invalidates its recipe. Check it before
    // that happens; target_observations binds the same digest to the zip bytes.
    if audio {
        for block in book.blocks() {
            for take in &block.takes {
                let Some(entry) = target_rhythm::observation(book, block, take) else { continue };
                if !entry.reproducible || take.cut.is_some() { continue; }
                let (_, plan) = book.acting_history(&block.id, take.n)?;
                let hash = take.file.strip_suffix(".flac").and_then(|name| name.rsplit_once('-'))
                    .ok_or("missing target digest")?.1;
                let digest = blake3::Hash::from_hex(hash).map_err(|e| e.to_string())?;
                target_rhythm::confirmed_insertion(plan, take, entry, digest)?;
            }
        }
    }
    let mut left = LIMIT;
    for sample in samples(book).filter(|s| chosen(selected, s)) {
        if !sample.consent || storage::check_sample_metadata(sample).is_err() {
            return Err(conflict());
        }
        if let Some(text) = &sample.transcript { charge(&mut left, text.text.len() as u64)?; }
        let op = storage::operation_id(root, sample)?;
        let file = root.join(format!("performance-{op}.wav"));
        for item in [root, file.as_path()] {
            let meta = fs::symlink_metadata(item).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            let linked = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
            #[cfg(not(windows))]
            let linked = meta.is_symlink();
            if linked || (item == file && !meta.is_file()) {
                return Err("invalid recording path".into());
            }
        }
        let mut wav = Vec::new();
        fs::File::open(file).and_then(|file| file.take(left + 1).read_to_end(&mut wav))
            .map_err(|e| e.to_string())?;
        charge(&mut left, wav.len() as u64)?;
        storage::check_wav(sample, &wav)?;
        files.push((path(sample), wav));
    }
    if selected.is_some_and(|ids| ids.len() != files.len()) { return Err(conflict()); }
    if let Some(doc) = &mut book.performance {
        if !audio { doc.takes = None; }
        // Only recorded recipes are portable. Provisional plans belong to a live writer revision.
        let history: BTreeSet<_> = doc.takes.iter().flatten().map(|t| &t.plan_id).collect();
        let stale = doc.plans.iter().flatten().filter(|p| !history.contains(&p.id))
            .map(|p| p.id.clone()).collect();
        book.remove_current_plans(&stale);
    }
    redact(book, selected)
}

pub(super) fn import<R: Read + Seek>(
    root: &Path, pid: &str, book: &mut SpeechProject, archive: &mut CheckedZip<R>,
    declared: &BTreeMap<&str, &Asset>, selected: Option<&BTreeSet<String>>,
) -> Result<(), String> {
    if book.performance.is_none() { return Ok(()); }
    let mut left = LIMIT;
    let mut kept = BTreeMap::new();
    for sample in samples(book).filter(|s| s.availability == Availability::Available) {
        if let Some(text) = &sample.transcript { charge(&mut left, text.text.len() as u64)?; }
        let name = path(sample);
        let asset = declared[name.as_str()];
        // CheckedZip bounds every decoded chunk by this exact size before writing.
        charge(&mut left, asset.size)?;
        let mut wav = Vec::new();
        archive.copy(&name, &mut wav, Some((asset.size, &asset.sha256)))?;
        storage::check_wav(sample, &wav)?;
        if chosen(selected, sample) { kept.insert(sample.id.clone(), wav); }
    }
    redact(book, selected)?;
    book.validate_performance()?;
    let writes: Vec<_> = samples(book).filter(|s| chosen(selected, s))
        .map(|s| (s, kept[&s.id].as_slice())).collect();
    storage::stage_history(root, pid, book, &writes)
}
