use super::*;
use speech_setup::{package_catalogue::FileEntry, MoveWriter};
use std::fs;

#[cfg(test)]
mod tests;

impl Receipt {
    fn matching_pin(&self, target: &Receipt, member: &Member) -> Option<&Member> {
        self.files.iter().find(|f| f.bytes == member.bytes && f.sha256 == member.sha256
            && self.model_path(f) == target.model_path(member))
    }
}

impl Plan {
    // Receipt::resolve flattens each transport pin into consecutive final destinations.
    pub(super) fn pin_groups(&self) -> Result<Vec<(&FileEntry, &[Member])>> {
        let mut members = self.receipt.files.as_slice();
        let mut groups = Vec::with_capacity(self.selection.files().len());
        for pin in self.selection.files() {
            let count = if pin.extract == Extract::None { 1 } else { pin.contents.len() };
            ensure!(count != 0 && count <= members.len(), "invalid_layout");
            let (group, rest) = members.split_at(count);
            groups.push((pin, group));
            members = rest;
        }
        ensure!(members.is_empty(), "invalid_layout");
        Ok(groups)
    }

    pub(super) fn reusable_pins(&self, polling: bool) -> Result<Map<String, PathBuf>> {
        let sessions = &self.owner;
        let _permit = sessions.permit()?;
        let groups = self.pin_groups()?;
        let donors = sessions.access(|live| {
            Ok(live.index.installed.iter().filter(|(key, old)| {
                *key == &old.key && !old.shares_members() && old.unit != "drama3"
                    && !live.repairing.contains(*key)
                    && !live.removing.iter().flatten().any(|id| old.units.contains_key(id))
            }).map(|(_, receipt)| receipt.clone()).collect::<Vec<_>>())
        })?;
        let snapshot = sessions.catalogue();
        let mut sources = Map::new();
        let mut checked_receipts = Map::new();
        for (_, members) in groups {
            // Keep a single archive together, even if two damaged generations
            // happen to have complementary subsets of the required libraries.
            for donor in donors.iter().map(Some).chain(std::iter::once(None)) {
                if let Some(old) = donor {
                    if !members.iter().all(|m| old.matching_pin(&self.receipt, m).is_some()) { continue; }
                    let valid = match checked_receipts.get(&old.key) {
                        Some(&valid) => valid,
                        None => {
                            let valid = old.validate(&snapshot).is_ok() && receipt_matches(&sessions.root, old)?;
                            checked_receipts.insert(old.key.clone(), valid);
                            valid
                        }
                    };
                    if !valid { continue; }
                }
                let mut found = Vec::with_capacity(members.len());
                for member in members {
                    let path = if let Some(old) = donor {
                        // Generations always live in the profile, even with an external model store.
                        MoveWriter::generation_source(&sessions.root, &sessions.root.join("models"),
                            &format!("{BASE}/{}", old.destination(old.matching_pin(&self.receipt, member)
                                .context("missing_member")?)))?
                    } else {
                        MoveWriter::generation_source(&sessions.root, &sessions.models, &self.receipt.model_path(member))?
                    };
                    if !matches_pin(&path, member, polling)? { break; }
                    found.push((member.path.clone(), path));
                }
                if found.len() == members.len() {
                    sources.extend(found);
                    break;
                }
            }
        }
        Ok(sources)
    }
}

fn receipt_matches(root: &Path, receipt: &Receipt) -> Result<bool> {
    let path = MoveWriter::generation_source(root, &root.join("models"),
        &format!("{BASE}/{}/receipt.json", receipt.key))?;
    let expected = serde_json::to_vec(receipt)?;
    if !regular_sized(&path, expected.len() as u64)? { return Ok(false); }
    Ok(fs::read(path)? == expected)
}

fn regular_sized(path: &Path, bytes: u64) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    ensure!(!model_storage::linked(&metadata), "unsafe_generation");
    Ok(metadata.is_file() && metadata.len() == bytes)
}

fn matches_pin(path: &Path, member: &Member, polling: bool) -> Result<bool> {
    if !regular_sized(path, member.bytes)? { return Ok(false); }
    if polling {
        return speech_setup::generation_intact(path, &member.sha256)
            .map_err(|_| anyhow::anyhow!("verification_failed"));
    }
    // Admission, resume and publication never trust a polling cache. MoveWriter
    // also resolves each path again and hashes the actual staged copy at commit.
    Ok(speech_setup::sha256_file(path, &|| false)?.as_ref() == Some(&member.sha256))
}
