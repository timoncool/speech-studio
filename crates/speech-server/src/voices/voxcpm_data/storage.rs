use super::*;
use std::fs::{self, File};
use std::io::ErrorKind;
use tempfile::TempDir;

pub(super) fn safe(path: &Path) -> Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(error("reparse_point"));
        }
    }
    if meta.is_symlink() || !(meta.is_dir() || meta.is_file()) {
        return Err(error("unsafe_path"));
    }
    Ok(Some(meta))
}

pub(super) fn checked(path: &Path, digest: &str) -> Result<Vec<u8>> {
    safe(path)?.ok_or_else(|| error("missing_file"))?;
    let bytes = fs::read(path)?;
    if sha(&bytes) != digest {
        return Err(error("checksum"));
    }
    Ok(bytes)
}

fn json(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| error("serialization"))
}

fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    safe(path)?;
    crate::platform::fs::write_atomic(path, bytes).map_err(|_| error("atomic_write"))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Entry {
    pub(super) dataset_id: String,
    pub(super) revision: u64,
    request: String,
    payload: String,
    pub(super) digest: String,
    object: String,
}

impl Entry {
    fn directory(&self, root: &Path) -> Result<PathBuf> {
        if !valid_id(&self.dataset_id) || !valid_id(&self.object) {
            return Err(error("invalid_index"));
        }
        let dataset = root.join(&self.dataset_id);
        safe(&dataset)?.ok_or_else(|| error("missing_dataset"))?;
        let dir = dataset.join(&self.object);
        safe(&dir)?.ok_or_else(|| error("missing_revision"))?;
        Ok(dir)
    }

    pub(super) fn load(&self, root: &Path) -> Result<Snapshot> {
        let bytes = checked(&self.directory(root)?.join("snapshot.json"), &self.digest)?;
        let snapshot: Snapshot = serde_json::from_slice(&bytes).map_err(|_| error("invalid_snapshot"))?;
        snapshot.validate()?;
        Ok(snapshot)
    }

    fn view(&self, root: &Path) -> Result<Dataset> {
        Ok(self.load(root)?.view(&self.dataset_id, self.revision))
    }
}

pub(super) struct Catalog {
    pub(super) root: PathBuf,
    entries: Vec<Entry>,
    _lock: Option<File>,
}

impl Catalog {
    pub(super) fn find(&self, id: &str, revision: Option<u64>) -> Result<&Entry> {
        self.entries.iter().rev().find(|e| e.dataset_id == id && revision.is_none_or(|n| e.revision == n))
            .ok_or_else(|| error("not_found"))
    }

    pub(super) fn sources(&self, id: &str) -> Result<PathBuf> {
        self.find(id, Some(1))?.directory(&self.root)
    }

    fn replay(&self, request: &str, payload: &str) -> Result<Option<Dataset>> {
        let Some(entry) = self.entries.iter().find(|e| e.request == request) else {
            return Ok(None);
        };
        if entry.payload != payload {
            return Err(error("request_conflict"));
        }
        entry.view(&self.root).map(Some)
    }

    // Only the atomic index replacement makes a staged object visible to readers.
    fn commit(mut self, snapshot: Snapshot, entry: Entry, stage: TempDir) -> Result<Dataset> {
        snapshot.validate()?;
        let bytes = json(&snapshot)?;
        let entry = Entry { digest: sha(&bytes), ..entry };
        publish(&stage.path().join("snapshot.json"), &bytes)?;
        let view = entry.view(&self.root)?;
        self.entries.push(entry);
        let mut index = json(&self.entries)?;
        index.extend_from_slice(sha(&index).as_bytes());
        publish(&self.root.join("catalog"), &index)?;
        stage.keep();
        Ok(view)
    }
}

fn stage(parent: &Path) -> Result<(TempDir, String)> {
    let dir = tempfile::Builder::new().prefix("rev-").tempdir_in(parent)?;
    let name = dir.path().file_name().and_then(|s| s.to_str()).ok_or_else(|| error("invalid_stage"))?;
    let name = name.to_owned();
    Ok((dir, name))
}

impl Store {
    pub(super) fn catalog(&self, write: bool) -> Result<Catalog> {
        let mut root = self.root.clone();
        safe(&root)?.ok_or_else(|| error("missing_root"))?;
        for part in ["training", "voxcpm2", "datasets"] {
            root.push(part);
            if safe(&root)?.is_none() {
                if !write {
                    return Ok(Catalog { root, entries: Vec::new(), _lock: None });
                }
                fs::create_dir_all(&root)?;
                safe(&root)?.ok_or_else(|| error("missing_root"))?;
            }
        }
        let lock = if write {
            let path = root.join("writer.lock");
            safe(&path)?;
            let file = File::options().read(true).write(true).create(true).truncate(false).open(path)?;
            file.lock()?;
            Some(file)
        } else {
            None
        };
        let path = root.join("catalog");
        let entries = if safe(&path)?.is_some() {
            let bytes = fs::read(path)?;
            let (body, digest) = bytes.split_at(bytes.len().saturating_sub(64));
            if sha(body).as_bytes() != digest {
                return Err(error("index_checksum"));
            }
            serde_json::from_slice(body).map_err(|_| error("invalid_index"))?
        } else {
            Vec::new()
        };
        Ok(Catalog { root, entries, _lock: lock })
    }

    pub(crate) fn list(&self) -> Result<Vec<Summary>> {
        let catalog = self.catalog(false)?;
        catalog.entries.iter().filter(|e| e.revision == 1).map(|e| {
            Ok(catalog.find(&e.dataset_id, None)?.view(&catalog.root)?.summary)
        }).collect()
    }

    pub(crate) fn history(&self, id: &str) -> Result<Vec<Summary>> {
        let catalog = self.catalog(false)?;
        catalog.find(id, None)?;
        catalog.entries.iter().filter(|e| e.dataset_id == id)
            .map(|e| Ok(e.view(&catalog.root)?.summary)).collect()
    }

    pub(crate) fn read(&self, id: &str, revision: Option<u64>) -> Result<Dataset> {
        let catalog = self.catalog(false)?;
        catalog.find(id, revision)?.view(&catalog.root)
    }

    pub(crate) fn wav(&self, id: &str, revision: u64, clip_id: &str) -> Result<Vec<u8>> {
        let catalog = self.catalog(false)?;
        let snapshot = catalog.find(id, Some(revision))?.load(&catalog.root)?;
        let audio = snapshot.audio.get(clip_id).ok_or_else(|| error("unknown_clip").at(clip_id))?;
        checked(&catalog.sources(id)?.join(format!("source-{}.wav", audio.index)), &audio.source_sha)
            .map_err(|e| e.at(clip_id))
    }

    pub(crate) fn import(&self, manifest: Manifest, parts: Vec<(String, Vec<u8>)>) -> Result<Dataset> {
        if !valid_id(&manifest.request_id) {
            return Err(error("invalid_request"));
        }
        check_ids(&manifest.clips)?;
        let mut files = HashMap::new();
        for (id, bytes) in parts {
            if !valid_id(&id) || files.insert(id.clone(), bytes).is_some() {
                return Err(error("invalid_part").at(&id));
            }
        }
        let mut ordered = Vec::new();
        for clip in &manifest.clips {
            let bytes = files.remove(&clip.clip_id).ok_or_else(|| error("missing_part").at(&clip.clip_id))?;
            ordered.push((sha(&bytes), bytes));
        }
        if let Some(id) = files.keys().next() {
            return Err(error("extra_part").at(id));
        }
        let request = sha(manifest.request_id.as_bytes());
        let hashes: Vec<_> = ordered.iter().map(|(hash, _)| hash).collect();
        let payload = sha(&json(&("import", &manifest, hashes))?);
        let catalog = self.catalog(true)?;
        if let Some(previous) = catalog.replay(&request, &payload)? {
            return Ok(previous);
        }
        if !manifest.consent {
            return Err(error("consent_required"));
        }
        let dataset_id = uuid::Uuid::new_v4().simple().to_string();
        let dataset = catalog.root.join(&dataset_id);
        fs::create_dir(&dataset)?;
        let (stage, object) = stage(&dataset)?;
        let mut snapshot = Snapshot { clips: manifest.clips, consent: true, audio: Default::default() };
        for (index, (clip, (digest, bytes))) in snapshot.clips.iter().zip(ordered).enumerate() {
            let audio = prepare::ingest(stage.path(), index, clip, digest, &bytes)
                .map_err(|e| e.at(&clip.clip_id))?;
            snapshot.audio.insert(clip.clip_id.clone(), audio);
        }
        catalog.commit(snapshot, Entry {
            dataset_id, revision: 1, request, payload, digest: String::new(), object,
        }, stage)
    }

    pub(crate) fn revise(&self, id: &str, edit: Edit) -> Result<Dataset> {
        if !valid_id(&edit.request_id) {
            return Err(error("invalid_request"));
        }
        let request = sha(edit.request_id.as_bytes());
        let payload = sha(&json(&("edit", id, &edit))?);
        let catalog = self.catalog(true)?;
        if let Some(previous) = catalog.replay(&request, &payload)? {
            return Ok(previous);
        }
        let latest = catalog.find(id, None)?;
        if latest.revision != edit.expected_revision {
            return Err(Error { current_revision: Some(latest.revision), ..error("revision_conflict") });
        }
        let mut snapshot = latest.load(&catalog.root)?;
        snapshot.clips = edit.clips;
        snapshot.consent = edit.consent;
        let revision = latest.revision + 1;
        let (stage, object) = stage(&catalog.root.join(id))?;
        catalog.commit(snapshot, Entry {
            dataset_id: id.to_owned(), revision, request, payload, digest: String::new(), object,
        }, stage)
    }
}
