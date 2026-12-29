mod prepare;
mod storage;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub(crate) use prepare::Prepared;

#[derive(Debug, Serialize)]
pub(crate) struct Error {
    pub(crate) code: &'static str,
    pub(crate) clip_id: Option<String>,
    pub(crate) current_revision: Option<u64>,
}

fn error(code: &'static str) -> Error {
    Error { code, clip_id: None, current_revision: None }
}

impl Error {
    fn at(mut self, id: &str) -> Self {
        if valid_id(id) {
            self.clip_id = Some(id.to_owned());
        }
        self
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        error(match e.kind() {
            NotFound => "missing_file",
            PermissionDenied => "access_denied",
            AlreadyExists => "collision",
            StorageFull => "storage_full",
            _ => "storage_io",
        })
    }
}

type Result<T> = std::result::Result<T, Error>;

fn sha(bytes: &[u8]) -> String {
    digest_hex(&Sha256::digest(bytes))
}

fn digest_hex(digest: &[u8]) -> String {
    use std::fmt::Write;

    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !matches!(id.to_ascii_uppercase().as_str(), "MANIFEST" | "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9")
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Split {
    Train,
    Holdout,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Clip {
    pub(crate) clip_id: String,
    pub(crate) text: String,
    pub(crate) split: Split,
    pub(crate) enabled: bool,
    pub(crate) ref_clip_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(crate) request_id: String,
    pub(crate) consent: bool,
    pub(crate) clips: Vec<Clip>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    pub(crate) request_id: String,
    pub(crate) expected_revision: u64,
    pub(crate) consent: bool,
    pub(crate) clips: Vec<Clip>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Audio {
    index: usize,
    original_text: String,
    source_sha: String,
    pcm_sha: String,
    wav_sha: String,
    frames_16k: usize,
    sample_rate: u32,
    frames: usize,
    warnings: Vec<String>,
}

impl Audio {
    fn patches(&self) -> usize {
        self.frames_16k.div_ceil(2560)
    }
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    consent: bool,
    clips: Vec<Clip>,
    audio: std::collections::BTreeMap<String, Audio>,
}

#[derive(Serialize)]
pub(crate) struct Summary {
    pub(crate) dataset_id: String,
    pub(crate) revision: u64,
    pub(crate) train_count: usize,
    pub(crate) holdout_count: usize,
}

#[derive(Serialize)]
pub(crate) struct Dataset {
    #[serde(flatten)]
    pub(crate) summary: Summary,
    pub(crate) consent: bool,
    pub(crate) clips: Vec<ClipInfo>,
}

#[derive(Serialize)]
pub(crate) struct ClipInfo {
    #[serde(flatten)]
    pub(crate) clip: Clip,
    pub(crate) sample_rate: u32,
    pub(crate) frames: usize,
    pub(crate) patches: usize,
    pub(crate) warnings: Vec<String>,
}

pub(crate) struct Store {
    root: PathBuf,
}

impl Store {
    pub(crate) fn new(data_root: &Path) -> Self {
        Self { root: data_root.to_owned() }
    }
}

fn check_ids(clips: &[Clip]) -> Result<()> {
    let mut seen = HashSet::new();
    for clip in clips {
        if !valid_id(&clip.clip_id) || !seen.insert(&clip.clip_id) {
            return Err(error("invalid_clip_id").at(&clip.clip_id));
        }
    }
    Ok(())
}

impl Snapshot {
    fn validate(&self) -> Result<()> {
        check_ids(&self.clips)?;
        let clips: HashMap<_, _> = self.clips.iter().map(|c| (&c.clip_id, c)).collect();
        let mut groups = HashMap::new();
        for clip in &self.clips {
            let id = &clip.clip_id;
            let audio = self.audio.get(id).ok_or_else(|| error("unknown_clip").at(id))?;
            if clip.text.trim().is_empty() || clip.text.contains(['\t', '\r', '\n', '\0']) {
                return Err(error("invalid_text").at(id));
            }
            if clip.enabled && groups.insert(&audio.pcm_sha, clip.split).is_some_and(|s| s != clip.split) {
                return Err(error("split_duplicate").at(id));
            }
            if let Some(reference) = &clip.ref_clip_id {
                let other = clips.get(reference).ok_or_else(|| error("missing_ref").at(id))?;
                let source = self.audio.get(reference).ok_or_else(|| error("unknown_clip").at(id))?;
                if !other.enabled || other.split != clip.split || source.pcm_sha == audio.pcm_sha {
                    return Err(error("invalid_ref").at(id));
                }
            }
        }
        if clips.len() != self.audio.len() {
            return Err(error("clip_set_changed"));
        }
        if !self.clips.iter().any(|c| c.enabled && c.split == Split::Train) {
            return Err(error("no_train"));
        }
        Ok(())
    }

    fn view(&self, id: &str, revision: u64) -> Dataset {
        let count = |split| self.clips.iter().filter(|c| c.enabled && c.split == split).count();
        Dataset {
            summary: Summary {
                dataset_id: id.to_owned(),
                revision,
                train_count: count(Split::Train),
                holdout_count: count(Split::Holdout),
            },
            consent: self.consent,
            clips: self.clips.iter().map(|clip| {
                let audio = &self.audio[&clip.clip_id];
                ClipInfo {
                    clip: clip.clone(),
                    sample_rate: audio.sample_rate,
                    frames: audio.frames,
                    patches: audio.patches(),
                    warnings: audio.warnings.clone(),
                }
            }).collect(),
        }
    }
}
