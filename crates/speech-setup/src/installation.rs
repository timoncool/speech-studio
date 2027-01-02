use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use transaction::Transaction;

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "legacy_tcpp.rs"]
mod legacy_tcpp;

#[path = "parakeet_reuse.rs"]
mod parakeet_reuse;

pub(super) fn io_error(error: io::Error) -> DlError {
    if let Some(cause) = error.get_ref().and_then(|e| e.downcast_ref::<DlError>()) {
        return cause.clone();
    }
    let detail = error.to_string();
    if detail.contains("recovery failed:") || detail.starts_with("committed;") {
        return DlError::new("io", detail);
    }
    match error.kind() {
        ErrorKind::WouldBlock => DlError::new("busy", format!("{}: {detail}", t!("setup-component-busy"))),
        ErrorKind::Interrupted => DlError::new(CANCELLED, format!("{}: {detail}", t!("setup-paused"))),
        ErrorKind::StorageFull => DlError::new("disk_space", detail),
        _ => DlError::new("io", detail),
    }
}

impl From<io::Error> for DlError {
    fn from(error: io::Error) -> Self {
        io_error(error)
    }
}

fn invalid(message: impl Into<String>) -> DlError {
    DlError::new("invalid_installation", message)
}

fn checkpoint(cancel: &dyn Fn() -> bool) -> Result<(), DlError> {
    if cancel() { Err(cancelled()) } else { Ok(()) }
}

#[derive(Default)]
pub(super) struct Names(HashMap<String, (PathBuf, bool)>);

fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_uppercase()
}

impl Names {
    pub(super) fn reserve(&mut self, path: &Path, directory: bool) -> Result<(), String> {
        for ancestor in path.ancestors().take_while(|p| !p.as_os_str().is_empty()) {
            let dir = directory || ancestor != path;
            let (original, was_dir) = match self.0.entry(key(ancestor)) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert((ancestor.to_owned(), dir));
                    continue;
                }
                std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
            };
            if !dir || !*was_dir || original != ancestor {
                return Err(format!("conflicting installation paths: {} and {}", original.display(), path.display()));
            }
        }
        Ok(())
    }
}

pub(super) fn selection<'a>(all: &'a [Component], ids: &[String]) -> Vec<&'a Component> {
    all.iter().filter(|c| c.delivery == Delivery::Download && ids.iter().any(|x| x == c.id)).collect()
}

fn valid_target(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    (rel.starts_with("models/") || rel.starts_with("tools/")) && safe_relative(rel)
        && !matches!(lower.as_str(), "models/active.json" | "models/active.json.tmp")
        && !lower.split('/').any(|s| s.ends_with(".part") || s.ends_with(".part.done") || s.ends_with(".json.tmp"))
}

pub(super) fn plan(
    roots: &Roots, selected: &[&Component], addresses: &[(&str, &str)], names: &mut Names,
) -> Result<(Vec<Planned>, Vec<Marker>), DlError> {
    for name in ["active.json", "active.json.tmp"] {
        names.reserve(&roots.models.join(name), false).map_err(invalid)?;
    }
    let mut files: Vec<Planned> = Vec::new();
    let mut markers = Vec::new();
    for (ci, c) in selected.iter().enumerate() {
        let included = |f: &FileSpec| addresses.is_empty() || addresses.contains(&(c.id, f.dest_rel));
        let archives = c.files.iter().filter(|f| f.extract != Extract::None);
        let count = archives.clone().count();
        let chosen = archives.filter(|f| included(f)).count();
        if chosen != 0 && chosen != count {
            return Err(invalid(format!("ambiguous archive subset: {}", c.id)));
        }
        for m in c.markers {
            let direct = c.files.iter().find(|f| f.extract == Extract::None && f.dest_rel == m.rel);
            if !addresses.is_empty() && !direct.map_or(chosen > 0, included) {
                continue;
            }
            markers.push(*m);
            if !valid_target(m.rel) {
                return Err(invalid(format!("unsafe marker: {}", m.rel)));
            }
            roots.checked(m.rel)?;
        }
        for f in c.files.iter().filter(|f| included(f)) {
            if !valid_target(f.dest_rel) {
                return Err(invalid(format!("unsafe destination: {}", f.dest_rel)));
            }
            #[cfg(all(windows, target_arch = "x86_64"))]
            if legacy_tcpp::pair_member(f.dest_rel) {
                return Err(invalid(format!("legacy engine destination: {}", f.dest_rel)));
            }
            if let Some(other) = files.iter().find(|p| p.f.dest_rel == f.dest_rel) {
                if (other.f.sha256, other.f.size, other.f.extract) != (f.sha256, f.size, f.extract) {
                    return Err(invalid(format!("conflicting pins: {}", f.dest_rel)));
                }
                continue;
            }
            let part = roots.part(f);
            for target in [roots.target(f.dest_rel), part.clone(), done_manifest_path(&part)] {
                names.reserve(&target, false).map_err(invalid)?;
            }
            if is_program(f) || f.extract != Extract::None {
                names.reserve(&roots.record(f), false).map_err(invalid)?;
            }
            files.push(Planned { ci, f, part });
        }
    }
    Ok((files, markers))
}

pub(super) fn check_space(root: &Path, all: &[Component], ids: &[String]) -> Result<(), DlError> {
    check_space_in(&Roots::resolve(root).absolute()?, all, ids)
}

pub(super) fn check_space_in(roots: &Roots, all: &[Component], ids: &[String]) -> Result<(), DlError> {
    let selected = selection(all, ids);
    let (files, _) = plan(roots, &selected, &[], &mut Names::default())?;
    check_pins(roots, &selected, &[], &files.iter().map(|p| p.f).collect::<Vec<_>>())
}

pub(super) fn complete_archive(
    selected: &[&Component], addresses: &[(&str, &str)], file: &FileSpec, record: &Receipt,
) -> bool {
    let has_member = |path: &str, expect: u64| record.record.files.iter().any(|member|
        member.path == path && (expect == 0 || member.size == expect));
    selected.iter().filter(|c| {
        (addresses.is_empty() || addresses.contains(&(c.id, file.dest_rel)))
            && c.files.iter().any(|f| f.dest_rel == file.dest_rel)
    }).all(|c| {
        if super::synthesis_component(c) && record.record.files.iter().any(|x| !record.digests.contains_key(&x.path)) {
            return false;
        }
        // A single bundle must supply both binaries. For split packages the
        // individual markers establish ownership; check_markers checks the pair.
        if file.extract == Extract::Pick && c.files.iter().filter(|f| f.extract == Extract::Pick).count() == 1 {
            let dir = Path::new(file.dest_rel).parent().unwrap();
            if !FFMPEG_PICK.iter().all(|name| record.record.files.iter().any(|member|
                key(Path::new(&member.path)) == key(&dir.join(name)))) {
                return false;
            }
        }
        c.markers.iter().all(|marker| {
            archive_marker_owner(c, marker) != Some(file.dest_rel) || has_member(marker.rel, marker.expect)
        })
    })
}

fn missing_program(files: &[Planned], members: &HashMap<String, u64>) -> Option<PathBuf> {
    for p in files.iter().filter(|p| p.f.extract == Extract::Pick) {
        let dir = Path::new(p.f.dest_rel).parent().unwrap();
        for name in FFMPEG_PICK {
            let program = dir.join(name);
            if !members.keys().any(|s| key(Path::new(s)) == key(&program)) {
                return Some(program);
            }
        }
    }
    None
}

pub(super) fn direct_ready(roots: &Roots, f: &FileSpec, cancel: &dyn Fn() -> bool) -> Result<bool, DlError> {
    let path = roots.checked(f.dest_rel)?;
    if !regular_below(&roots.base(f.dest_rel), &path)?.is_some_and(|m| m.len() == f.size)
        || executable_copy_needed(&path, f.dest_rel)?
        || !super::matches_digest(roots, f.dest_rel, f.sha256, cancel)? {
        return Ok(false);
    }
    if !is_program(f) { return Ok(true); }
    match receipt(roots, f)? {
        Some(r) => Ok(program_receipt(f, &r)),
        None => Ok(roots.models != roots.data.join("models")
            && regular_below(&roots.base(f.dest_rel), &roots.record(f))?.is_none()),
    }
}

pub(super) fn intact(
    roots: &Roots, selected: &[&Component], addresses: &[(&str, &str)], cancel: &dyn Fn() -> bool,
) -> Result<bool, DlError> {
    let mut names = Names::default();
    let (files, markers) = plan(roots, selected, addresses, &mut names)?;
    let mut members = HashMap::new();
    for p in &files {
        checkpoint(cancel)?;
        let f = p.f;
        if f.extract == Extract::None {
            if !direct_ready(roots, f, cancel)? {
                return Ok(false);
            }
            members.insert(f.dest_rel.to_owned(), f.size);
        } else {
            let Some(record) = receipt(roots, f)? else { return Ok(false) };
            if !complete_archive(selected, addresses, f, &record) || !archive_ready(roots, f, &record, true, cancel)? {
                return Ok(false);
            }
            for member in record.record.files {
                let path = roots.checked(&member.path)?;
                names.reserve(&path, false).map_err(invalid)?;
                members.insert(member.path, member.size);
            }
        }
    }
    checkpoint(cancel)?;
    if missing_program(&files, &members).is_some() {
        return Ok(false);
    }
    for marker in markers {
        if !members.contains_key(marker.rel) || !file_ok(&roots.checked(marker.rel)?, marker.expect) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn check_pins(
    roots: &Roots, selected: &[&Component], addresses: &[(&str, &str)], pins: &[&FileSpec],
) -> Result<(), DlError> {
    let mut budget = storage::Budget::default();
    for &f in pins {
        let base = roots.base(f.dest_rel);
        let dest = roots.target(f.dest_rel);
        let installed = if f.extract == Extract::None {
            regular_below(&base, &dest)?.is_some_and(|m| m.len() == f.size)
                && digest(&dest, &|| false)? == f.sha256
        } else if let Some(record) = receipt(roots, f)? {
            let valid = valid_archive(roots, f, &record, Some(&|| false))?
                && complete_archive(selected, addresses, f, &record);
            #[cfg(unix)]
            if valid {
                for member in &record.record.files {
                    if executable_copy_needed(&roots.target(&member.path), &member.path)? {
                        budget.add(roots, &base, member.size);
                    }
                }
            }
            valid
        } else {
            false
        };
        if !installed {
            admission_space(roots, f, &mut budget)?;
        } else if f.extract == Extract::None && executable_copy_needed(&dest, f.dest_rel)? {
            budget.add(roots, &base, f.size);
        }
    }
    budget.check(roots)
}

pub(super) fn admission_space(roots: &Roots, f: &FileSpec, budget: &mut storage::Budget) -> Result<(u64, u64), DlError> {
    let part = roots.part(f);
    let cache = roots.cache_base(f);
    regular_below(&cache, &done_manifest_path(&part))?;
    let ready = regular_below(&cache, &part)?.is_some_and(|m| m.len() == f.size)
        && super::cached_digest(part.clone(), f.sha256, &|| false, || {
            super::opened_identity(&std::fs::File::open(&part)?)
        })?;
    if !ready && parakeet_reuse::candidate(roots, f, &|| false, None)?.is_some() {
        return neighbor_space(roots, f, budget);
    }
    pending_file_space(roots, f, ready, budget)
}

// A plain weight is downloaded next to its destination, on the transaction volume.
fn move_weight(f: &FileSpec) -> bool {
    f.extract == Extract::None && f.dest_rel.starts_with("models/") && !is_program(f)
        && matches!(Path::new(f.dest_rel).extension().and_then(|x| x.to_str()),
            Some("gguf" | "safetensors" | "bin" | "onnx" | "pth" | "pt" | "ckpt" | "onnx_data" | "data" | "npz"))
}

fn neighbor_space(roots: &Roots, f: &FileSpec, budget: &mut storage::Budget) -> Result<(u64, u64), DlError> {
    if move_weight(f) {
        budget.add(roots, &roots.base(f.dest_rel), f.size);
        Ok((f.size, f.size))
    } else {
        pending_file_space(roots, f, true, budget)
    }
}

pub(super) fn pending_file_space(
    roots: &Roots, f: &FileSpec, verified_source: bool, budget: &mut storage::Budget,
) -> Result<(u64, u64), DlError> {
    let cache = roots.cache_base(f);
    let part = roots.part(f);
    let resumed = if verified_source {
        f.size
    } else {
        let data = regular_below(&cache, &part)?;
        let done = regular_below(&cache, &done_manifest_path(&part))?;
        if data.is_some_and(|m| m.len() == f.size) && done.is_some() {
            // Budget only chunks the downloader can actually resume for this pin.
            let verified = verified_parts::read(&part, f.size, Some(f.sha256), &|| false)?;
            // Older releases left bare offsets. They cannot prove an individual
            // chunk, but an already complete file can still be reused by hash.
            if verified.is_empty() && done.is_some_and(|m| m.len() == f.size.div_ceil(CHUNK) * 8)
                && super::cached_digest(part.clone(), f.sha256, &|| false, || {
                    super::opened_identity(&std::fs::File::open(&part)?)
                })?
            {
                f.size
            } else {
                verified.keys().map(|&off| CHUNK.min(f.size - off)).sum()
            }
        } else {
            0
        }
    };
    let rest = f.size.saturating_sub(resumed);
    let stage = if move_weight(f) { 0 } else if f.extract == Extract::None { f.size } else { f.size.saturating_mul(2) };
    budget.add(roots, &cache, rest);
    budget.add(roots, &roots.base(f.dest_rel), stage);
    Ok((resumed, rest.saturating_add(stage)))
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

use storage::linked;

#[cfg(all(windows, target_arch = "x86_64"))]
fn inspect(root: &Path, path: &Path) -> Result<Option<fs::Metadata>, DlError> {
    inspect_below(&root.join("models"), path)
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn regular(root: &Path, path: &Path) -> Result<Option<fs::Metadata>, DlError> {
    regular_below(&root.join("models"), path)
}

// Only the configured root itself may be a junction. Cache files are outside the journal.
fn inspect_below(root: &Path, path: &Path) -> Result<Option<fs::Metadata>, DlError> {
    let rel = path.strip_prefix(root).map_err(|e| invalid(e.to_string()))?;
    let mut ancestors = rel.iter();
    let mut parent = root.to_owned();
    ancestors.next_back().ok_or_else(|| invalid("missing component root"))?;
    for part in ancestors {
        parent.push(part);
        match metadata(&parent)? {
            None => return Ok(None),
            Some(m) if m.is_dir() && !linked(&m) => {}
            _ => return Err(invalid(format!("unsafe directory: {}", parent.display()))),
        }
    }
    Ok(metadata(path)?)
}

pub(super) fn regular_below(root: &Path, path: &Path) -> Result<Option<fs::Metadata>, DlError> {
    match inspect_below(root, path)? {
        Some(m) if !m.is_file() || linked(&m) => Err(invalid(format!("unsafe file: {}", path.display()))),
        other => Ok(other),
    }
}

pub(super) fn digest(path: &Path, cancel: &dyn Fn() -> bool) -> Result<String, DlError> {
    checkpoint(cancel)?;
    sha256_file(path, cancel)?.ok_or_else(cancelled)
}

#[derive(Serialize, serde::Deserialize)]
pub(super) struct Receipt {
    #[serde(flatten)]
    pub(super) record: ArchiveRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archive: Option<String>,
    #[serde(default)]
    digests: BTreeMap<String, String>,
}

pub(super) fn receipt(roots: &Roots, f: &FileSpec) -> Result<Option<Receipt>, DlError> {
    let path = roots.record(f);
    if regular_below(&roots.base(f.dest_rel), &path)?.is_none() {
        return Ok(None);
    }
    match serde_json::from_slice(&fs::read(&path)?) {
        Ok(r) => Ok(Some(r)),
        Err(e) => {
            tracing::warn!("invalid receipt {}: {e}", path.display());
            Ok(None)
        }
    }
}

pub(super) fn program_receipt(f: &FileSpec, r: &Receipt) -> bool {
    r.archive.is_none() && r.record.sha256 == f.sha256
        && matches!(r.record.files.as_slice(), [x] if x.path == f.dest_rel && x.size == f.size)
}

fn member(f: &FileSpec, path: &str) -> bool {
    let dir = Path::new(f.dest_rel).parent().unwrap();
    if !valid_target(path) || !Path::new(path).starts_with(dir) || path == f.dest_rel
        || path.eq_ignore_ascii_case(&format!("{}.json", f.dest_rel)) {
        return false;
    }
    if f.extract == Extract::Tree {
        return Path::new(path) != dir;
    }
    let leaf = leaf_of(path);
    Path::new(path).parent() == Some(dir) && match f.extract {
        Extract::Libs => is_shared_library(leaf),
        Extract::Pick => FFMPEG_PICK.iter().any(|name| name.eq_ignore_ascii_case(leaf)),
        Extract::Flat => true,
        _ => false,
    }
}

pub(super) fn archive_present(roots: &Roots, f: &FileSpec) -> Result<bool, DlError> {
    let Some(r) = receipt(roots, f)? else { return Ok(false) };
    valid_archive(roots, f, &r, None)
}

// Only verified extraction may issue ownership. Keep the witness in the profile,
// outside a movable model library, and never derive deletion paths from it.
#[derive(Serialize, serde::Deserialize)]
struct Ownership {
    archive: String,
    sha256: String,
    digests: BTreeMap<String, String>,
}

fn ownership_path(roots: &Roots, f: &FileSpec) -> PathBuf {
    use sha2::{Digest, Sha256};
    let id: String = Sha256::digest(f.dest_rel.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    roots.data.join("tools/.speech-owned").join(format!("{id}.json"))
}

fn ownership(roots: &Roots, f: &FileSpec, sha256: &str) -> Result<Option<Ownership>, DlError> {
    let path = ownership_path(roots, f);
    if regular_below(&roots.data, &path)?.is_none() {
        return Ok(None);
    }
    if !single_link(&path)? {
        return Err(invalid(format!("shared ownership record: {}", path.display())));
    }
    let owned: Ownership = serde_json::from_slice(&fs::read(&path)?)
        .map_err(|e| invalid(format!("{}: {e}", path.display())))?;
    Ok((owned.archive == f.dest_rel && owned.sha256 == sha256).then_some(owned))
}

pub(super) fn removable_members(roots: &Roots, all: &[Component], f: &FileSpec) -> Result<Vec<PathBuf>, DlError> {
    let Some(r) = receipt(roots, f)? else { return Ok(Vec::new()) };
    // Legacy records establish availability, not ownership of unmarked files.
    if r.archive.as_deref() != Some(f.dest_rel) || r.record.url != f.url || r.digests.is_empty()
        || !valid_archive(roots, f, &r, Some(&|| false))? {
        return Ok(Vec::new());
    }
    let Some(owned) = ownership(roots, f, f.sha256)? else { return Ok(Vec::new()) };
    let protected = protect_in(roots, all, f)?;
    let mut paths = Vec::new();
    for x in r.record.files {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if legacy_tcpp::pair_member(&x.path) {
            continue;
        }
        let path = roots.checked(&x.path)?;
        if !protected.contains(&key(&path))
            && owned.digests.get(&x.path).is_some_and(|h| r.digests.get(&x.path) == Some(h)) {
            paths.push(path);
        }
    }
    paths.push(ownership_path(roots, f));
    Ok(paths)
}

pub(super) fn status_archive(roots: &Roots, c: &Component, f: &FileSpec, verify: bool) -> Result<bool, DlError> {
    let Some(r) = receipt(roots, f)? else { return Ok(false) };
    Ok(complete_archive(&[c], &[], f, &r) && archive_ready(roots, f, &r, verify, &|| false)?)
}

fn archive_ready(roots: &Roots, f: &FileSpec, r: &Receipt, verify: bool, cancel: &dyn Fn() -> bool) -> Result<bool, DlError> {
    if !valid_archive(roots, f, r, None)? { return Ok(false); }
    for member in &r.record.files {
        checkpoint(cancel)?;
        if executable_copy_needed(&roots.target(&member.path), &member.path)? { return Ok(false); }
        if verify && !r.digests.is_empty() {
            let Some(hash) = r.digests.get(&member.path) else { return Ok(false) };
            if !super::matches_digest(roots, &member.path, hash, cancel)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(super) fn valid_archive(roots: &Roots, f: &FileSpec, r: &Receipt, verify: Option<&dyn Fn() -> bool>) -> Result<bool, DlError> {
    if r.record.sha256 != f.sha256 || r.record.files.is_empty()
        || r.archive.as_deref().map_or(r.record.url != f.url, |name| name != f.dest_rel) {
        return Ok(false);
    }
    let base = roots.base(f.dest_rel);
    let mut names = Names::default();
    for x in &r.record.files {
        if let Some(cancel) = verify {
            checkpoint(cancel)?;
        }
        if !member(f, &x.path) || roots.base(&x.path) != base {
            return Err(invalid(format!("invalid archive member in receipt: {}", x.path)));
        }
        let path = roots.checked(&x.path)?;
        names.reserve(&path, false).map_err(invalid)?;
        let Some(meta) = inspect_below(&base, &path)? else { return Ok(false) };
        if linked(&meta) {
            let target = fs::read_link(&path)?;
            if !target.to_str().is_some_and(|s| safe_relative(s) && !s.contains('/')) {
                return Err(invalid(format!("unsafe library link: {}", x.path)));
            }
            let sibling = path.with_file_name(&target);
            if !r.record.files.iter().any(|other| member(f, &other.path) && roots.target(&other.path) == sibling) {
                return Err(invalid(format!("foreign library link: {}", x.path)));
            }
            if regular_below(&base, &sibling)?.is_none() {
                return Ok(false);
            }
        }
        let meta = fs::metadata(&path)?;
        if !meta.is_file() || meta.len() != x.size {
            return Ok(false);
        }
        if let Some(cancel) = verify {
            if !r.digests.is_empty() && r.digests.get(&x.path) != Some(&digest(&path, cancel)?) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn save(tx: &mut Transaction, roots: &Roots, f: &FileSpec, r: Receipt) -> Result<Vec<u8>, DlError> {
    let path = roots.record(f);
    let staged = tx.stage_path(&path)?;
    let bytes = serde_json::to_vec_pretty(&r).map_err(|e| invalid(e.to_string()))?;
    fs::write(&staged, &bytes)?;
    tx.replace(&path, &staged)?;
    Ok(bytes)
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn protect(root: &Path, all: &[Component], owner: &FileSpec) -> Result<HashSet<String>, DlError> {
    protect_in(&Roots::new(root, &root.join("models")), all, owner)
}

fn protect_in(roots: &Roots, all: &[Component], owner: &FileSpec) -> Result<HashSet<String>, DlError> {
    let mut paths = HashSet::new();
    for c in all {
        for marker in c.markers {
            paths.insert(key(&roots.target(marker.rel)));
        }
        for f in c.files {
            paths.insert(key(&roots.target(f.dest_rel)));
            paths.insert(key(&roots.record(f)));
            let dir = PathBuf::from(key(Path::new(f.dest_rel).parent().unwrap()));
            let base = PathBuf::from(key(Path::new(owner.dest_rel).parent().unwrap()));
            if f.dest_rel != owner.dest_rel && f.extract != Extract::None
                && (dir.starts_with(&base) || base.starts_with(&dir)) {
                if let Some(other) = receipt(roots, f)? {
                    for x in other.record.files {
                        if member(f, &x.path) {
                            paths.insert(key(&roots.target(&x.path)));
                        }
                    }
                }
            }
        }
    }
    Ok(paths)
}

pub(super) fn obsolete(
    roots: &Roots, before: &ArchiveRecord, written: &[PathBuf], anchors: &[PathBuf], hashes: &BTreeMap<String, String>,
    protected: &HashSet<String>, cancel: &dyn Fn() -> bool,
) -> Result<Vec<PathBuf>, DlError> {
    let mut result = Vec::new();
    let kept: HashSet<_> = written.iter().map(|path| key(path)).collect();
    let mut replaced_dirs = HashSet::new();
    for old in &before.files {
        if !valid_target(&old.path) || !anchors.contains(&roots.target(&old.path)) {
            continue;
        }
        let path = roots.checked(&old.path)?;
        let Some(parent) = path.parent() else { continue };
        if replaced_dirs.contains(parent) {
            continue;
        }
        let Some(meta) = inspect_below(&roots.base(&old.path), &path)? else { continue };
        if meta.is_file() && !linked(&meta) && meta.len() == old.size
            && (hashes.is_empty() || hashes.get(&old.path) == Some(&digest(&path, cancel)?)) {
            replaced_dirs.insert(parent.to_owned());
        }
    }
    for old in &before.files {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if legacy_tcpp::pair_member(&old.path) {
            continue;
        }
        if !valid_target(&old.path) {
            continue;
        }
        let path = roots.target(&old.path);
        let name = leaf_of(&old.path).to_ascii_lowercase();
        let library = name.ends_with(".dll") || name.ends_with(".dylib") || name.ends_with(".so")
            || name.rsplit_once(".so.").is_some_and(|(_, version)| {
                version.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            });
        if !library || protected.contains(&key(&path)) || kept.contains(&key(&path))
            || !path.parent().is_some_and(|dir| replaced_dirs.contains(dir)) {
            continue;
        }
        let Some(meta) = inspect_below(&roots.base(&old.path), &path)? else { continue };
        if !meta.is_file() || linked(&meta) || meta.len() != old.size || !single_link(&path)? {
            continue;
        }
        if hashes.is_empty() || hashes.get(&old.path) == Some(&digest(&path, cancel)?) {
            result.push(path);
        }
    }
    Ok(result)
}

fn single_link(path: &Path) -> io::Result<bool> {
    let file = File::open(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        #[derive(Default)]
        struct FileStandardInfo {
            allocation_size: i64,
            end_of_file: i64,
            links: u32,
            delete_pending: u8,
            directory: u8,
        }
        extern "system" {
            fn GetFileInformationByHandleEx(handle: *mut std::ffi::c_void, class: i32, info: *mut std::ffi::c_void, size: u32) -> i32;
        }
        let mut info = FileStandardInfo::default();
        let ok = unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), 1, std::ptr::from_mut(&mut info).cast(), std::mem::size_of_val(&info) as u32) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.links == 1)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(file.metadata()?.nlink() == 1)
    }
}

fn ready_part(root: &Path, p: &Planned, cancel: &dyn Fn() -> bool, progress: &ProgressCb) -> Result<bool, DlError> {
    let done = done_manifest_path(&p.part);
    let part = regular_below(root, &p.part)?;
    let manifest = regular_below(root, &done)?;
    let complete = manifest.is_some() && completed_offsets(&p.part, p.f.size)?.len() as u64 == p.f.size.div_ceil(CHUNK);
    if part.as_ref().is_some_and(|m| m.len() == p.f.size || complete) {
        match verify_download(p.f, &p.part, cancel, progress, 0, p.f.size) {
            Ok(()) => return Ok(true),
            Err(e) if e.code == "hash_mismatch" && manifest.is_some() && !complete => {
                tracing::debug!("resuming incomplete {}", p.part.display());
            }
            Err(e) => {
                if matches!(e.code, "hash_mismatch" | "size_mismatch") {
                    discard_part(&p.part);
                }
                return Err(e);
            }
        }
    }
    for (path, meta) in [(&p.part, part), (&done, manifest)] {
        if meta.is_some() && !single_link(path)? {
            return Err(invalid(format!("shared download cache file: {}", path.display())));
        }
    }
    Ok(false)
}

enum Source {
    Active,
    Part,
    Neighbor { path: PathBuf, app: String, local: Option<File> },
}

fn executable_copy_needed(path: &Path, rel: &str) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(is_program_marker(rel) && fs::metadata(path)?.permissions().mode() & 0o111 != 0o111)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, rel);
        Ok(false)
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)?.permissions().mode();
    fs::set_permissions(path, fs::Permissions::from_mode((mode & 0o777) | 0o755))
}

fn prepare_direct(
    tx: &mut Transaction, roots: &Roots, p: &Planned, source: &Source, cancel: &dyn Fn() -> bool,
) -> Result<(), DlError> {
    let f = p.f;
    let dest = roots.target(f.dest_rel);
    let input = match source {
        Source::Active if !executable_copy_needed(&dest, f.dest_rel)? => None,
        Source::Active => Some(&dest),
        Source::Neighbor { path, .. } => Some(path),
        Source::Part => Some(&p.part),
    };
    if let Some(input) = input {
        // Never publish a link to a neighbour or a shared cache file.
        let stage = tx.stage_path(&dest)?;
        if matches!(source, Source::Part) && move_weight(f) {
            if !single_link(input)? {
                return Err(invalid("shared model download"));
            }
            tx.stage_download(&dest, input, &stage)?;
            if !single_link(&stage)? {
                return Err(invalid("shared staged model"));
            }
        } else if let Source::Neighbor { local: Some(file), .. } = source {
            parakeet_reuse::check_source(roots, file, f.size)?;
            io::copy(&mut file.take(f.size), &mut File::create_new(&stage)?)?;
            parakeet_reuse::check_source(roots, file, f.size)?;
            if !single_link(&stage)? {
                return Err(invalid("shared staged model"));
            }
        } else {
            fs::copy(input, &stage)?;
        }
        verify_download(f, &stage, cancel, &|_| {}, 0, f.size)?;
        #[cfg(unix)]
        if f.dest_rel.starts_with("tools/") {
            make_executable(&stage)?;
        }
        tx.replace(&dest, &stage)?;
    }
    if is_program(f) && (input.is_some() || !receipt(roots, f)?.is_some_and(|r| program_receipt(f, &r))) {
        save_program(tx, roots, f)?;
    }
    Ok(())
}

pub(super) fn save_program(tx: &mut Transaction, roots: &Roots, f: &FileSpec) -> Result<(), DlError> {
    save(tx, roots, f, Receipt {
        archive: None,
        record: ArchiveRecord {
            sha256: f.sha256.into(), url: f.url.into(),
            files: vec![RecordedFile { path: f.dest_rel.into(), size: f.size }],
        },
        digests: BTreeMap::new(),
    })?;
    Ok(())
}

struct Installation<'a> {
    roots: &'a Roots,
    #[cfg(all(windows, target_arch = "x86_64"))]
    root: &'a Path,
    all: &'a [Component],
    names: Names,
    prepared: HashMap<String, u64>,
    reserved: HashSet<String>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    migrations: HashMap<PathBuf, Vec<u8>>,
    #[cfg(all(test, windows, target_arch = "x86_64"))]
    test_pins: Option<legacy_tcpp::TestPins>,
    cancel: &'a dyn Fn() -> bool,
    progress: &'a ProgressCb<'a>,
}

impl Installation<'_> {
    fn unpack(&mut self, tx: &mut Transaction, p: &Planned, component: &Component) -> Result<(), DlError> {
        let roots = self.roots;
        let f = p.f;
        (self.progress)(json!({ "stage": "download", "phase": "extract", "file": f.dest_rel, "msg": t!("setup-unpacking", file = f.dest_rel) }));
        checkpoint(self.cancel)?;
        let dir = tx.stage_path(&roots.record(f))?.with_file_name("unpack");
        verify_download(f, &p.part, self.cancel, &|_| {}, 0, f.size)?;
        let extracted = extract_archive(&p.part, f.dest_rel, f.extract, &dir).map_err(|e| DlError::new("extract", e))?;
        let parent = Path::new(f.dest_rel).parent().unwrap();
        let mut files = Vec::new();
        let mut digests = BTreeMap::new();
        let mut written = Vec::new();
        for staged in extracted {
            checkpoint(self.cancel)?;
            let rel = parent.join(staged.strip_prefix(&dir).map_err(|e| invalid(e.to_string()))?);
            let path = rel.to_string_lossy().replace('\\', "/");
            if !member(f, &path) || roots.base(&path) != roots.base(f.dest_rel) {
                return Err(invalid(format!("unexpected archive member: {path}")));
            }
            #[cfg(all(windows, target_arch = "x86_64"))]
            if legacy_tcpp::pair_member(&path) {
                return Err(invalid(format!("archive overlaps legacy engine: {path}")));
            }
            let dest = roots.checked(&path)?;
            if self.reserved.contains(&key(&dest)) {
                return Err(invalid(format!("archive overlaps another target: {path}")));
            }
            self.names.reserve(&dest, false).map_err(invalid)?;
            #[cfg(unix)]
            if is_program_marker(&path) {
                make_executable(&staged)?;
            }
            digests.insert(path.clone(), digest(&staged, self.cancel)?);
            let size = fs::metadata(&staged)?.len();
            self.prepared.insert(path.clone(), size);
            files.push(RecordedFile { path, size });
            tx.replace(&dest, &staged)?;
            written.push(dest);
        }
        if let Some(mut before) = receipt(roots, f)?.filter(|r| {
            r.archive.as_deref() == Some(f.dest_rel) && r.record.sha256 != f.sha256 && !r.digests.is_empty()
        }) {
            // The old index cannot choose an engine directory. Only a pinned replacement
            // of this component's installed entry point can authorize library retirement.
            let archive = Path::new(f.dest_rel);
            let anchors: Vec<_> = written.iter().filter(|dest| {
                let Some(dir) = dest.parent() else { return false };
                if dir == roots.models || dir == roots.data.join("models") || dir == roots.data.join("tools") {
                    return false;
                }
                component.markers.iter().any(|m| roots.target(m.rel) == **dest)
                    || component.markers.is_empty() && f.extract == Extract::Flat
                        && dest.file_name() == archive.file_stem() && dest.file_name() == dir.file_name()
            }).cloned().collect();
            let owned = ownership(roots, f, &before.record.sha256)?;
            let hashes = &before.digests;
            before.record.files.retain(|x| {
                member(f, &x.path) && roots.base(&x.path) == roots.base(f.dest_rel)
                    && owned.as_ref().and_then(|o| o.digests.get(&x.path)).is_some_and(|h| hashes.get(&x.path) == Some(h))
            });
            let protected = protect_in(roots, self.all, f)?;
            for old in obsolete(roots, &before.record, &written, &anchors, &before.digests, &protected, self.cancel)? {
                self.names.reserve(&old, false).map_err(invalid)?;
                tx.retire(&old)?;
            }
        }
        let proof = ownership_path(roots, f);
        let staged = tx.stage_path(&proof)?;
        let owned = Ownership { archive: f.dest_rel.into(), sha256: f.sha256.into(), digests };
        fs::write(&staged, serde_json::to_vec(&owned).map_err(|e| invalid(e.to_string()))?)?;
        tx.replace(&proof, &staged)?;
        let _bytes = save(tx, roots, f, Receipt {
            archive: Some(f.dest_rel.into()),
            record: ArchiveRecord { sha256: f.sha256.into(), url: f.url.into(), files },
            digests: owned.digests,
        })?;
        #[cfg(all(windows, target_arch = "x86_64"))]
        if roots.models == roots.data.join("models") && legacy_tcpp::retire(self, tx, component, f, &written)? {
            self.migrations.insert(roots.record(f), _bytes);
        }
        Ok(())
    }

    fn check_markers(&self, files: &[Planned], markers: &[Marker]) -> Result<(), DlError> {
        if let Some(program) = missing_program(files, &self.prepared) {
            return Err(invalid(format!("missing program: {}", program.display())));
        }
        for m in markers {
            self.roots.checked(m.rel)?;
            if !self.prepared.get(m.rel).is_some_and(|size| m.expect == 0 || m.expect == *size) {
                return Err(invalid(format!("invalid prepared marker: {}", m.rel)));
            }
        }
        Ok(())
    }

    fn verify(&self, selected: &[&Component], addresses: &[(&str, &str)], files: &[Planned], markers: &[Marker]) -> Result<(), DlError> {
        let roots = self.roots;
        #[cfg(all(windows, target_arch = "x86_64"))]
        for (path, expected) in &self.migrations {
            if regular_below(&roots.data, path)?.is_none() || !single_link(path)? || fs::read(path)? != *expected {
                return Err(invalid(format!("changed engine receipt: {}", path.display())));
            }
        }
        let mut members = HashMap::new();
        for p in files {
            checkpoint(self.cancel)?;
            let f = p.f;
            if f.extract == Extract::None {
                verify_download(f, &roots.checked(f.dest_rel)?, self.cancel, self.progress, 0, f.size)?;
                if is_program(f) && !receipt(roots, f)?.is_some_and(|r| program_receipt(f, &r)) {
                    return Err(invalid(format!("invalid program receipt: {}", f.dest_rel)));
                }
                members.insert(f.dest_rel.to_string(), f.size);
            } else {
                let r = receipt(roots, f)?.ok_or_else(|| invalid(format!("missing receipt: {}", f.dest_rel)))?;
                if !valid_archive(roots, f, &r, Some(self.cancel))? || !complete_archive(selected, addresses, f, &r) {
                    return Err(invalid(format!("invalid archive installation: {}", f.dest_rel)));
                }
                members.extend(r.record.files.into_iter().map(|x| (x.path, x.size)));
            }
        }
        if members != self.prepared {
            return Err(invalid("installation records changed during publication"));
        }
        for m in markers {
            let path = roots.checked(m.rel)?;
            if !file_ok(&path, m.expect) || executable_copy_needed(&path, m.rel)? {
                return Err(invalid(format!("invalid installed marker: {}", m.rel)));
            }
        }
        Ok(())
    }
}

pub(super) fn fetch<'a, T>(
    #[cfg(not(all(test, windows, target_arch = "x86_64")))] repo_root: &'a Path,
    #[cfg(all(test, windows, target_arch = "x86_64"))] repo_root: impl Into<legacy_tcpp::TestRoot<'a>>,
    all: &[Component], ids: &[String], cancel: &dyn Fn() -> bool, progress: &ProgressCb,
    neighbor: impl Fn(&Path, u64) -> Option<(PathBuf, String)>, completed: impl FnOnce(&[&Component]) -> T,
) -> Result<T, DlError> {
    #[cfg(all(test, windows, target_arch = "x86_64"))]
    let context = repo_root.into();
    #[cfg(all(test, windows, target_arch = "x86_64"))]
    let repo_root = context.repo_root;
    fetch_in(&Roots::resolve(repo_root),
        #[cfg(all(test, windows, target_arch = "x86_64"))]
        context,
        all, ids, cancel, progress, neighbor, completed)
}

pub(super) fn fetch_in<'a, T>(
    roots: &Roots,
    #[cfg(all(test, windows, target_arch = "x86_64"))] context: impl Into<legacy_tcpp::TestRoot<'a>>,
    all: &[Component], ids: &[String], cancel: &dyn Fn() -> bool, progress: &ProgressCb,
    neighbor: impl Fn(&Path, u64) -> Option<(PathBuf, String)>, completed: impl FnOnce(&[&Component]) -> T,
) -> Result<T, DlError> {
    execute(&roots.absolute()?, None,
        #[cfg(all(test, windows, target_arch = "x86_64"))]
        context,
        all, ids, &[], &PackageMirrors::new(), cancel, progress, neighbor, || Ok((None, ())), || Ok(()), completed)
}

pub(super) fn execute<'a, T, G>(
    roots: &Roots, reservation: Option<Transaction>,
    #[cfg(all(test, windows, target_arch = "x86_64"))] context: impl Into<legacy_tcpp::TestRoot<'a>>,
    all: &[Component], ids: &[String], addresses: &[(&str, &str)], mirrors: &PackageMirrors,
    cancel: &dyn Fn() -> bool, progress: &ProgressCb,
    neighbor: impl Fn(&Path, u64) -> Option<(PathBuf, String)>,
    activate: impl FnOnce() -> Result<(Option<Vec<u8>>, G), DlError>,
    verify: impl FnOnce() -> Result<(), DlError>, completed: impl FnOnce(&[&Component]) -> T,
) -> Result<T, DlError> {
    checkpoint(cancel)?;
    let selected = selection(all, ids);
    if selected.is_empty() {
        return Err(DlError::new("nothing_to_download", t!("downloads-nothing-to-download")));
    }
    let mut reserved = HashSet::new();
    for f in all.iter().flat_map(|c| c.files) {
        reserved.insert(key(&roots.target(f.dest_rel)));
        if is_program(f) || f.extract != Extract::None {
            reserved.insert(key(&roots.record(f)));
        }
    }
    let mut install = Installation {
        roots, all, names: Names::default(), prepared: HashMap::new(), reserved, cancel, progress,
        #[cfg(all(windows, target_arch = "x86_64"))]
        root: &roots.data,
        #[cfg(all(windows, target_arch = "x86_64"))]
        migrations: HashMap::new(),
        #[cfg(all(test, windows, target_arch = "x86_64"))]
        test_pins: context.into().test_pins,
    };
    let (files, markers) = plan(roots, &selected, addresses, &mut install.names)?;
    let selected_ids: Vec<String> = selected.iter().map(|c| c.id.to_string()).collect();
    checkpoint(cancel)?;
    let mut tx = match reservation {
        Some(tx) => tx,
        None => Transaction::begin(&roots.data, &roots.models)?,
    };
    // Contending storage writers fail fast; component IDs may also be held by
    // another profile or a completion callback after its transaction committed.
    let _claim = claim(&selected_ids, cancel, &|| {
        progress(json!({ "stage": "download", "phase": "waiting", "msg": t!("setup-waiting-other") }))
    })?;
    checkpoint(cancel)?;
    let mut sources = Vec::new();
    let mut downloads = Vec::new();
    let mut budget = storage::Budget::default();
    #[cfg(unix)]
    let mut executable_copies = Vec::new();
    for p in &files {
        checkpoint(cancel)?;
        let f = p.f;
        let dest = roots.target(f.dest_rel);
        let base = roots.base(f.dest_rel);
        if f.extract == Extract::None {
            install.prepared.insert(f.dest_rel.to_owned(), f.size);
            if regular_below(&base, &dest)?.is_some_and(|m| m.len() == f.size) {
                match verify_download(f, &dest, cancel, progress, 0, f.size) {
                    Ok(()) => {
                        if executable_copy_needed(&dest, f.dest_rel)? {
                            budget.add(roots, &base, f.size);
                        }
                        sources.push(Source::Active);
                        continue;
                    }
                    Err(e) if e.code == "hash_mismatch" => tracing::warn!("{}", e.detail),
                    Err(e) => return Err(e),
                }
            }
        } else if let Some(r) = receipt(roots, f)? {
            if valid_archive(roots, f, &r, Some(cancel))? && complete_archive(&selected, addresses, f, &r) {
                for x in r.record.files {
                    let path = roots.checked(&x.path)?;
                    install.prepared.insert(x.path.clone(), x.size);
                    install.names.reserve(&path, false).map_err(invalid)?;
                    #[cfg(unix)]
                    if executable_copy_needed(&path, &x.path)? {
                        budget.add(roots, &base, x.size);
                        executable_copies.push(path);
                    }
                }
                sources.push(Source::Active);
                continue;
            }
        }
        checkpoint(cancel)?;
        let ready = ready_part(&roots.cache_base(f), p, cancel, progress)?;
        if !ready {
            if f.extract == Extract::None {
                if let Some(source) = parakeet_reuse::candidate(roots, f, cancel, Some(progress))? {
                    neighbor_space(roots, f, &mut budget)?;
                    sources.push(source);
                    continue;
                }
                if let Some((path, app)) = neighbor(&dest, f.size) {
                    checkpoint(cancel)?;
                    let candidate = verify_download(f, &path, cancel, progress, 0, f.size);
                    checkpoint(cancel)?;
                    match candidate {
                        Ok(()) => {
                            neighbor_space(roots, f, &mut budget)?;
                            sources.push(Source::Neighbor { path, app, local: None });
                            continue;
                        }
                        Err(e) if e.code == CANCELLED => return Err(e),
                        Err(e) => tracing::warn!("{} from {app} rejected: {e}; downloading {}", path.display(), f.dest_rel),
                    }
                }
            }
            downloads.push(p);
        }
        pending_file_space(roots, f, ready, &mut budget)?;
        sources.push(Source::Part);
    }
    budget.check(roots)?;
    #[cfg(unix)]
    for path in executable_copies {
        let copy = tx.stage_path(&path)?;
        fs::copy(&path, &copy)?;
        make_executable(&copy)?;
        tx.replace(&path, &copy)?;
    }
    if !downloads.is_empty() {
        checkpoint(cancel)?;
        download_parts(roots, &selected, &downloads, mirrors, cancel, progress)?;
        let total = downloads.iter().map(|p| p.f.size).fold(0u64, u64::saturating_add);
        let mut checked = 0u64;
        for p in downloads {
            checkpoint(cancel)?;
            let transferred = |mut event: serde_json::Value| {
                event["from_network"] = serde_json::Value::Bool(true);
                progress(event);
            };
            if let Err(e) = verify_download(p.f, &p.part, cancel, &transferred, checked, total) {
                if matches!(e.code, "hash_mismatch" | "size_mismatch") {
                    discard_part(&p.part);
                    return Err(e.at_download(p.f));
                }
                return Err(e);
            }
            checked = checked.saturating_add(p.f.size);
        }
    }
    for (p, source) in files.iter().zip(&sources) {
        checkpoint(cancel)?;
        if p.f.extract == Extract::None {
            prepare_direct(&mut tx, roots, p, source, cancel)?;
        } else if matches!(source, Source::Part) {
            install.unpack(&mut tx, p, selected[p.ci])?;
        }
    }
    install.check_markers(&files, &markers)?;
    checkpoint(cancel)?;
    let (selection, guard) = activate()?;
    let active = roots.models.join("active.json");
    if let Some(bytes) = &selection {
        let staged = tx.stage_path(&active)?;
        fs::write(&staged, bytes)?;
        tx.replace(&active, &staged)?;
    }
    tx.commit(cancel, || {
        if let Some(bytes) = &selection {
            if fs::read(&active)? != *bytes {
                return Err(io::Error::other("active selection changed"));
            }
        }
        install.verify(&selected, addresses, &files, &markers).map_err(|e| {
            let kind = if e.code == CANCELLED { ErrorKind::Interrupted } else { ErrorKind::InvalidData };
            io::Error::new(kind, e.detail)
        })?;
        verify().map_err(|e| {
            let kind = if e.code == CANCELLED { ErrorKind::Interrupted } else { ErrorKind::InvalidData };
            io::Error::new(kind, e)
        })?;
        for (p, source) in files.iter().zip(&sources) {
            if let Source::Neighbor { local: Some(file), .. } = source {
                parakeet_reuse::check_source(roots, file, p.f.size).map_err(io::Error::other)?;
                if !single_link(&roots.checked(p.f.dest_rel)?)? {
                    return Err(io::Error::other("shared migrated model"));
                }
            }
        }
        Ok(())
    })?;
    drop(guard);
    for (p, source) in files.iter().zip(sources) {
        match source {
            Source::Active => {}
            Source::Part => discard_part(&p.part),
            Source::Neighbor { app, .. } => {
                lock(taken()).insert(selected[p.ci].id.to_string(), app.clone());
                progress(json!({ "stage": "download", "phase": "taken", "file": p.f.dest_rel, "from": app,
                    "msg": t!("setup-taken-from", file = p.f.dest_rel, app = program_name(&app).to_string()) }));
            }
        }
    }
    Ok(completed(&selected))
}
