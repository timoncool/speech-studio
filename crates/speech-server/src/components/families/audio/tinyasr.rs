use crate::components::packages::Snapshot;
use anyhow::{ensure, Context, Result};
use speech_setup::package_catalogue::{Extract, Kind, Root};
use std::path::PathBuf;

#[derive(Clone, Copy)]
pub(crate) struct Pin(pub usize, pub &'static str);

#[rustfmt::skip]
#[path = "tinyasr/catalog.rs"]
mod catalog;
pub(crate) use catalog::{languages_for, PACKS};

pub(crate) const FILE_MODEL: &str = "tinyasr-en-ru-uk";
pub(crate) const FIRST_REVISION: &str = "56a6230b4e486b5cd00caff028644a8051bc3992";
const SOURCE: &str = "https://huggingface.co/amx-community/TinyASR-GGUF/resolve";

pub(crate) fn languages() -> Vec<&'static str> {
    let mut languages = PACKS
        .iter()
        .flat_map(|(unit, _, _)| languages_for(unit).iter().copied())
        .collect::<Vec<_>>();
    languages.sort_unstable();
    languages.dedup();
    languages
}

fn offered(snapshot: &Snapshot, unit: &str) -> bool {
    snapshot.units().is_some_and(|units| {
        units.iter().filter(|u| u.unit_id == unit).any(|u| {
            u.releases.iter().any(|r| {
                !r.withdrawn
                    && super::Receipt::resolve(snapshot, unit, &r.release_id, "q4_0").is_ok()
            })
        })
    })
}

pub(crate) fn supported_host() -> bool {
    let snapshot = Snapshot::current();
    Snapshot::tinyasr_server_supported() && PACKS.iter().any(|p| offered(&snapshot, p.0))
}

pub(crate) fn active(job: &super::JobSnapshot, unit: &str) -> bool {
    is_pack(unit) && job.0.selected.contains_key(unit)
}

pub(crate) fn release(lease: &super::Lease) -> &str {
    &lease.receipt.release
}

#[cfg(test)]
pub(crate) fn file_reason() -> &'static str {
    reason(FILE_MODEL)
}

pub(crate) fn reason(unit: &str) -> &'static str {
    if offered(&Snapshot::current(), unit) {
        "not_installed"
    } else {
        "missing_release"
    }
}

#[cfg(test)]
pub(crate) fn drain_fixture(sessions: &super::Sessions) -> Result<()> {
    sessions.drain(true)
}

pub(super) fn is_pack(unit: &str) -> bool {
    PACKS.iter().any(|p| p.0 == unit)
}

pub(crate) fn validate_declaration(
    release: &speech_setup::package_catalogue::Release,
) -> Result<()> {
    ensure!(
        !release.withdrawn
            && matches!(release.builds.as_slice(), [build] if build.needs.is_empty()),
        "invalid TinyASR declaration"
    );
    Ok(())
}

pub(super) fn validate(receipt: &super::Receipt, selection: &super::Selection) -> Result<()> {
    let Some(&(unit, path, pin)) = PACKS.iter().find(|p| p.0 == receipt.unit) else {
        ensure!(
            !selection.choices().iter().any(|c| c.protocol == "tinyasr"
                || is_pack(&c.unit_id)
                || matches!(c.unit_id.as_str(), "tinyasr-engine" | "tinyasr-silero")),
            "invalid TinyASR dependency"
        );
        return Ok(());
    };
    let ([choice], [build], [file]) = (selection.choices(), selection.builds(), selection.files())
    else {
        anyhow::bail!("invalid TinyASR layout");
    };
    ensure!(
        choice.unit_id == unit
            && choice.kind == Kind::Model
            && choice.family == "audio"
            && choice.protocol == "tinyasr"
            && choice.abi == "gguf"
            && choice.release_id == receipt.release
            && receipt.variant == "q4_0"
            && build.variant == "q4_0"
            && build.os == "any"
            && build.arch == "any"
            && build.backend == "any"
            && build.needs.is_empty()
            && matches!(build.roles.as_slice(), [r] if r.role == "weights" && r.file_id == file.file_id),
        "invalid TinyASR build"
    );
    let revision = &receipt.release;
    let name = format!("{unit}-q4_0.gguf");
    ensure!(
        revision.len() == 40
            && revision
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            && file.url == format!("{SOURCE}/{revision}/{name}")
            && file.mirrors.is_empty()
            && file.role == "weights"
            && file.root == Root::Models
            && file.path == path
            && file.path == format!("TinyASR-GGUF/{name}")
            && file.marker.as_deref() == Some(path)
            && file.extract == Extract::None
            && file.contents.is_empty()
            && file.bytes > 0,
        "invalid TinyASR weights"
    );
    if revision == FIRST_REVISION {
        ensure!(
            file.bytes == pin.0 as u64 && file.sha256 == pin.1,
            "TinyASR pin mismatch"
        );
    }
    Ok(())
}

pub(crate) fn model_path(lease: &super::Lease, release: &str, generation: &str) -> Result<PathBuf> {
    let receipt = &lease.receipt;
    let &(_, path, _) = PACKS
        .iter()
        .find(|p| p.0 == receipt.unit)
        .context("invalid TinyASR unit")?;
    ensure!(
        receipt.release == release && receipt.key == generation,
        "generation_changed"
    );
    // acquire verified the bytes and the sole weights role for this immutable receipt.
    lease.lookup(&format!("models/{path}"))
}

pub(crate) fn profile_busy(lease: &super::Lease) -> bool {
    lease
        .owner
        .access(|live| {
            let key = lease.generation();
            // This read holds its own lease, not a running audio job.
            Ok(live.index.pending.contains_key(&lease.receipt.unit)
                || live.resident.contains(key)
                || live.users.get(key).copied().unwrap_or_default() > 1)
        })
        .unwrap_or(true)
}

pub(crate) fn profile_files(lease: &super::Lease) -> Result<serde_json::Value> {
    let receipt = &lease.receipt;
    ensure!(is_pack(&receipt.unit), "generation_changed");
    model_path(lease, &receipt.release, &receipt.key)?;
    let [member] = receipt.files.as_slice() else {
        anyhow::bail!("invalid TinyASR layout");
    };
    Ok(serde_json::json!([{
        "fileId": "weights", "role": "weights", "bytes": member.bytes,
        "sha256": member.sha256, "missing": false
    }]))
}
