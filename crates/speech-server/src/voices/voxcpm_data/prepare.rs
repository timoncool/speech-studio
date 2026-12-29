use super::*;
use super::storage::{checked, safe, Catalog};
use crate::audio::{flags, wavio};
use crate::voices::voxcpm_train::{Finetune, Recipe};
use std::fs;
use std::io::Write;

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

// Bound the decoder by real chunk sizes, including the interleaved frame width.
fn layout(bytes: &[u8]) -> Option<(u32, usize)> {
    fn word(bytes: &[u8]) -> u32 {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE"
        || word(&bytes[4..]) as usize != bytes.len() - 8 {
        return None;
    }
    let mut chunks = &bytes[12..];
    let mut format = None;
    let mut result = None;
    while !chunks.is_empty() {
        let header = chunks.get(..8)?;
        let size = word(&header[4..]) as usize;
        let data = chunks.get(8..8 + size)?;
        match &header[..4] {
            b"fmt " => {
                if format.is_some() || size < 16 {
                    return None;
                }
                let channels = u16::from_le_bytes([data[2], data[3]]);
                let rate = word(&data[4..]);
                let width = u16::from_le_bytes([data[12], data[13]]);
                let bits = u16::from_le_bytes([data[14], data[15]]);
                if channels == 0 || !matches!(bits, 8 | 16 | 24 | 32) || rate == 0
                    || channels.checked_mul(bits / 8)? != width
                    || rate.checked_mul(width.into())? != word(&data[8..]) {
                    return None;
                }
                format = Some((rate, width as usize));
            }
            b"data" => {
                let (rate, width) = format?;
                if result.is_some() || size == 0 || size % width != 0 {
                    return None;
                }
                result = Some((rate, size / width));
            }
            _ => {}
        }
        chunks = chunks.get(8 + size + size % 2..)?;
    }
    result
}

pub(super) fn ingest(dir: &Path, index: usize, clip: &Clip, source_sha: String, bytes: &[u8]) -> Result<Audio> {
    let (sample_rate, frames) = layout(bytes).ok_or_else(|| error("invalid_wav"))?;
    let source = dir.join(format!("source-{index}.wav"));
    write_new(&source, bytes)?;
    checked(&source, &source_sha)?;
    let spec = hound::WavReader::open(&source).map_err(|_| error("invalid_wav"))?.spec();
    if spec.sample_rate != sample_rate || !matches!(spec.bits_per_sample, 8 | 16 | 24 | 32)
        || frames as u64 * 16000 / sample_rate as u64 > (u32::MAX as u64 - 128) / 4 {
        return Err(error("invalid_wav"));
    }
    let (mono, rate) = wavio::read_mono_f32(&source).map_err(|_| error("decode"))?;
    if rate != sample_rate || mono.len() != frames || mono.iter().any(|x| !x.is_finite()) {
        return Err(error("invalid_samples"));
    }
    let mut samples = wavio::to_16k(&mono, rate);
    if samples.is_empty() || samples.iter().any(|x| !x.is_finite()) {
        return Err(error("invalid_16k"));
    }
    let mut hash = Sha256::new();
    for sample in &mut samples {
        if *sample == 0.0 {
            *sample = 0.0; // Signed zero must not distinguish copies of the same PCM.
        }
        hash.update(sample.to_le_bytes());
    }
    let features = flags::measure(&samples, 16000, false, false);
    let mut warnings = Vec::new();
    for (raised, code) in [
        (features.speech_frac == 0.0, "silence"),
        (features.clip_events > 0 || features.clip_share >= flags::CLIP_SHARE, "clipping"),
        (features.speech_frac < 0.3, "little_speech"),
        (features.max_pause_s >= 1.2, "long_pause"),
        (features.edge_db >= -20.0, "edge"),
        (features.max_pause_s >= 0.25 && features.noise_db.is_some_and(|n| n >= -45.0), "pause_noise"),
    ] {
        if raised {
            warnings.push(code.to_owned());
        }
    }
    let path = dir.join(format!("{index}.wav"));
    if safe(&path)?.is_some() {
        return Err(error("collision"));
    }
    wavio::write_mono_f32(&path, &samples, 16000).map_err(|_| error("write_wav"))?;
    let wav = fs::read(path)?;
    let pcm_sha = digest_hex(&hash.finalize());
    if wav.get(wav.len().saturating_sub(samples.len() * 4)..).map(sha).as_ref() != Some(&pcm_sha) {
        return Err(error("pcm_checksum"));
    }
    Ok(Audio {
        index, original_text: clip.text.clone(), source_sha, pcm_sha,
        wav_sha: sha(&wav), frames_16k: samples.len(), sample_rate, frames, warnings,
    })
}

pub(crate) struct Prepared {
    dataset_id: String,
    revision: u64,
    pub(crate) digest: String,
    manifest: PathBuf,
    pub(crate) manifest_sha: String,
    max_patches: u32,
    kept_rows: usize,
    eval_rows: usize,
    pub(crate) warnings: Vec<String>,
}

fn authorized(catalog: &Catalog, id: &str, revision: u64) -> Result<(Snapshot, String)> {
    let entry = catalog.find(id, Some(revision))?;
    let snapshot = entry.load(&catalog.root)?;
    let latest = catalog.find(id, None)?;
    if !snapshot.consent || (latest.revision != revision && !latest.load(&catalog.root)?.consent) {
        return Err(error("consent_required"));
    }
    Ok((snapshot, entry.digest.clone()))
}

fn inputs(snapshot: &Snapshot, sources: &Path, attempt: &Path, create: bool) -> Result<()> {
    for clip in snapshot.clips.iter().filter(|c| c.enabled) {
        let audio = &snapshot.audio[&clip.clip_id];
        let verify = || -> Result<()> {
            checked(&sources.join(format!("source-{}.wav", audio.index)), &audio.source_sha)?;
            let name = format!("{}.wav", audio.index);
            let bytes = checked(&sources.join(&name), &audio.wav_sha)?;
            let path = attempt.join(name);
            if create {
                write_new(&path, &bytes)?;
            }
            checked(&path, &audio.wav_sha)?;
            Ok(())
        };
        verify().map_err(|e| e.at(&clip.clip_id))?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn prepare(&self, id: &str, revision: u64, max_patches: u32) -> Result<Prepared> {
        if max_patches == 0 {
            return Err(error("invalid_limit"));
        }
        let catalog = self.catalog(true)?;
        let (snapshot, digest) = authorized(&catalog, id, revision)?;
        let mut tsv = String::from("wav\ttext\tref_wav\n");
        let mut kept_rows = 0;
        let mut eval_rows = 0;
        for split in [Split::Train, Split::Holdout] {
            for clip in snapshot.clips.iter().filter(|c| c.enabled && c.split == split) {
                let audio = &snapshot.audio[&clip.clip_id];
                if audio.warnings.iter().any(|w| w == "silence") {
                    return Err(error("silence").at(&clip.clip_id));
                }
                if audio.patches() > max_patches as usize {
                    let reference = snapshot.clips.iter().any(|c| c.enabled && c.ref_clip_id.as_ref() == Some(&clip.clip_id));
                    return Err(error(if reference { "ref_over_cap" } else { "target_over_cap" }).at(&clip.clip_id));
                }
                tsv.push_str(&format!("{}.wav\t{}\t", audio.index, clip.text));
                if let Some(reference) = &clip.ref_clip_id {
                    tsv.push_str(&format!("{}.wav", snapshot.audio[reference].index));
                }
                tsv.push('\n');
                kept_rows += 1;
                eval_rows += usize::from(split == Split::Holdout);
            }
        }
        let sources = catalog.sources(id)?;
        let stage = tempfile::Builder::new().prefix("attempt-").tempdir_in(catalog.root.join(id))?;
        inputs(&snapshot, &sources, stage.path(), true)?;
        let manifest = stage.path().join("manifest.tsv");
        let manifest_sha = sha(tsv.as_bytes());
        write_new(&manifest, tsv.as_bytes())?;
        checked(&manifest, &manifest_sha)?;
        stage.keep();
        Ok(Prepared {
            dataset_id: id.to_owned(), revision, digest, manifest, manifest_sha,
            max_patches, kept_rows, eval_rows,
            warnings: if eval_rows == 0 { vec!["no_holdout".into()] } else { Vec::new() },
        })
    }

    pub(crate) fn finetune<'a>(&self, prepared: &'a Prepared, recipe: Recipe) -> Result<Finetune<'a>> {
        if prepared.max_patches != recipe.max_patches {
            return Err(error("limit_changed"));
        }
        let catalog = self.catalog(true)?;
        let (snapshot, digest) = authorized(&catalog, &prepared.dataset_id, prepared.revision)?;
        let attempt = prepared.manifest.parent().ok_or_else(|| error("invalid_attempt"))?;
        if digest != prepared.digest || attempt.parent() != Some(catalog.root.join(&prepared.dataset_id).as_path()) {
            return Err(error("snapshot_changed"));
        }
        let sources = catalog.sources(&prepared.dataset_id)?;
        safe(attempt)?.ok_or_else(|| error("missing_attempt"))?;
        checked(&prepared.manifest, &prepared.manifest_sha)?;
        inputs(&snapshot, &sources, attempt, false)?;
        Ok(Finetune {
            manifest: &prepared.manifest, kept_rows: prepared.kept_rows, eval_rows: prepared.eval_rows, recipe,
        })
    }
}
