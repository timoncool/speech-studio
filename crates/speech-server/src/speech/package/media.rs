use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Seek};
use std::path::Path;

use super::SpeechProject;

use crate::voices::checked_zip::{portable_keys, safe_name, CheckedZip};

pub(super) fn resources(project: &SpeechProject, audio: bool, version: u32) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut add = |category: &str, name: &str, required: bool| -> Result<(), String> {
        let ext = name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase());
        let allowed = match category {
            "audio" | "refs" => matches!(ext.as_deref(), Some("wav" | "flac")),
            "media" => matches!(ext.as_deref(), Some("wav" | "mp3" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" | "aif" | "aiff")),
            "cover" => matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg" | "webp")),
            _ => false,
        };
        let path = format!("{category}/{name}");
        if !safe_name(name) || !super::super::naming::safe_file(name) || !allowed {
            return Err(t!("speechproj-bad-path", path = path));
        }
        if required && !files.contains_key(&path) {
            let identities = portable_keys(&path);
            if identities.iter().any(|key| names.contains(key)) {
                return Err(t!("speechproj-bad-path", path = path));
            }
            names.extend(identities);
            let local = match category {
                "cover" => name.to_owned(),
                "audio" => format!("takes/{name}"),
                _ => path.clone(),
            };
            files.insert(path, local);
        }
        Ok(())
    };
    for block in project.blocks() {
        if let Some(reference) = &block.own_ref {
            add("refs", &reference.file, version >= 2)?;
        }
        if version >= 2 && !audio && (!block.takes.is_empty() || !block.ab.is_empty()
            || block.review == "approved" || block.approved_take_inferred || block.error.is_some()) {
            return Err(format!("block {}: take data without audio", block.id));
        }
        for take in &block.takes {
            add("audio", &take.file, audio)?;
        }
        if version >= 2 && block.ab.iter().flat_map(|vote| &vote.sides)
            .any(|side| !block.takes.iter().any(|take| take.n == side.take)) {
            return Err(format!("block {}: comparison points at a missing take", block.id));
        }
    }
    for clip in project.tracks.iter().flat_map(|track| &track.clips) {
        add("media", &clip.file, version >= 2)?;
    }
    if let Some(cover) = project.book.as_ref().and_then(|book| book.cover.as_deref()) {
        add("cover", cover, version >= 2)?;
    }
    Ok(files)
}

pub(super) fn read(root: &Path, local: &str) -> Result<Vec<u8>, String> {
    let file = root.join(local);
    for path in [root, file.parent().unwrap(), &file] {
        let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        #[cfg(windows)]
        let linked = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
        #[cfg(not(windows))]
        let linked = meta.is_symlink();
        if linked || (path == file && !meta.is_file()) {
            return Err(t!("speechproj-bad-path", path = local.to_owned()));
        }
    }
    fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))
}

pub(super) fn prepare<R: Read + Seek>(
    root: &Path, files: &BTreeMap<String, String>, archive: &mut CheckedZip<R>, assets: &BTreeMap<&str, &super::Asset>,
) -> Result<(), String> {
    for (path, local) in files {
        let file = root.join(local);
        let parent = file.parent().unwrap();
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        let output = fs::File::create_new(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let asset = assets[path.as_str()];
        archive.copy(path, output, Some((asset.size, &asset.sha256)))?;
    }
    Ok(())
}
