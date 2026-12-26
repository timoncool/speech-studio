use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use transaction::Transaction;

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "legacy_tcpp.rs"]
mod legacy_tcpp;

pub(super) fn io_error(error: io::Error) -> DlError {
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

fn selection<'a>(all: &'a [Component], ids: &[String]) -> Vec<&'a Component> {
    all.iter().filter(|c| c.delivery == Delivery::Download && ids.iter().any(|x| x == c.id)).collect()
}

fn valid_target(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    (rel.starts_with("models/") || rel.starts_with("tools/")) && safe_relative(rel)
        && !matches!(lower.as_str(), "models/active.json" | "models/active.json.tmp")
        && !lower.split('/').any(|s| s.ends_with(".part") || s.ends_with(".part.done") || s.ends_with(".json.tmp"))
}

fn plan(root: &Path, selected: &[&Component], names: &mut Names) -> Result<Vec<Planned>, DlError> {
    let mut files: Vec<Planned> = Vec::new();
    for (ci, c) in selected.iter().enumerate() {
        for m in c.markers {
            if !valid_target(m.rel) {
                return Err(invalid(format!("unsafe marker: {}", m.rel)));
            }
        }
        for f in c.files {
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
            let part = part_path(root, f);
            for target in [root.join(f.dest_rel), part.clone(), done_manifest_path(&part)] {
                names.reserve(&target, false).map_err(invalid)?;
            }
            if is_program(f) || f.extract != Extract::None {
                names.reserve(&record_path(root, f), false).map_err(invalid)?;
            }
            files.push(Planned { ci, f, part });
        }
    }
    Ok(files)
}

pub(super) fn check_space(root: &Path, all: &[Component], ids: &[String]) -> Result<(), DlError> {
    let files = plan(root, &selection(all, ids), &mut Names::default())?;
    let mut need = 0u64;
    for p in files {
        let f = p.f;
        let installed = if f.extract == Extract::None {
            file_ok(&root.join(f.dest_rel), f.size)
                && (!is_program(f) || read_record(root, f).is_some_and(|r| r.sha256 == f.sha256))
        } else {
            archive_installed(root, f)
        };
        if !installed {
            need = need.saturating_add(preparation_space(root, f));
        }
    }
    ensure_space(root, need)
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

// Only the models root itself may be a junction. Cache files are outside the journal.
fn inspect(root: &Path, path: &Path) -> Result<Option<fs::Metadata>, DlError> {
    let rel = path.strip_prefix(root).map_err(|e| invalid(e.to_string()))?;
    let mut ancestors = rel.iter();
    let mut parent = root.join(ancestors.next().ok_or_else(|| invalid("missing component root"))?);
    ancestors.next_back();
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

fn regular(root: &Path, path: &Path) -> Result<Option<fs::Metadata>, DlError> {
    match inspect(root, path)? {
        Some(m) if !m.is_file() || linked(&m) => Err(invalid(format!("unsafe file: {}", path.display()))),
        other => Ok(other),
    }
}

fn digest(path: &Path, cancel: &dyn Fn() -> bool) -> Result<String, DlError> {
    checkpoint(cancel)?;
    sha256_file(path, cancel)?.ok_or_else(cancelled)
}

#[derive(Serialize, serde::Deserialize)]
struct Receipt {
    #[serde(flatten)]
    record: ArchiveRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archive: Option<String>,
    #[serde(default)]
    digests: BTreeMap<String, String>,
}

fn receipt(root: &Path, f: &FileSpec) -> Result<Option<Receipt>, DlError> {
    let path = record_path(root, f);
    if regular(root, &path)?.is_none() {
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

fn program_receipt(f: &FileSpec, r: &Receipt) -> bool {
    r.record.sha256 == f.sha256 && matches!(r.record.files.as_slice(), [x] if x.path == f.dest_rel && x.size == f.size)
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

fn valid_archive(root: &Path, f: &FileSpec, r: &Receipt, cancel: &dyn Fn() -> bool) -> Result<bool, DlError> {
    if r.record.sha256 != f.sha256 || r.record.files.is_empty()
        || r.archive.as_deref().is_some_and(|name| name != f.dest_rel) {
        return Ok(false);
    }
    for x in &r.record.files {
        checkpoint(cancel)?;
        if !member(f, &x.path) {
            return Err(invalid(format!("invalid archive member in receipt: {}", x.path)));
        }
        let path = root.join(&x.path);
        let Some(meta) = inspect(root, &path)? else { return Ok(false) };
        if linked(&meta) {
            let target = fs::read_link(&path)?;
            if !target.to_str().is_some_and(|s| safe_relative(s) && !s.contains('/')) {
                return Err(invalid(format!("unsafe library link: {}", x.path)));
            }
            let sibling = path.with_file_name(&target);
            if !r.record.files.iter().any(|other| root.join(&other.path) == sibling) {
                return Err(invalid(format!("foreign library link: {}", x.path)));
            }
            if regular(root, &sibling)?.is_none() {
                return Ok(false);
            }
        }
        let meta = fs::metadata(&path)?;
        if !meta.is_file() || meta.len() != x.size {
            return Ok(false);
        }
        if !r.digests.is_empty() && r.digests.get(&x.path) != Some(&digest(&path, cancel)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn save(tx: &mut Transaction, root: &Path, f: &FileSpec, r: Receipt) -> Result<Vec<u8>, DlError> {
    let path = record_path(root, f);
    let staged = tx.stage_path(&path)?;
    let bytes = serde_json::to_vec_pretty(&r).map_err(|e| invalid(e.to_string()))?;
    fs::write(&staged, &bytes)?;
    tx.replace(&path, &staged)?;
    Ok(bytes)
}

fn protect(root: &Path, all: &[Component], owner: &FileSpec) -> Result<HashSet<String>, DlError> {
    let mut paths = HashSet::new();
    for c in all {
        for marker in c.markers {
            paths.insert(key(&root.join(marker.rel)));
        }
        for f in c.files {
            paths.insert(key(&root.join(f.dest_rel)));
            paths.insert(key(&record_path(root, f)));
            let dir = PathBuf::from(key(Path::new(f.dest_rel).parent().unwrap()));
            let base = PathBuf::from(key(Path::new(owner.dest_rel).parent().unwrap()));
            if f.dest_rel != owner.dest_rel && f.extract != Extract::None
                && (dir.starts_with(&base) || base.starts_with(&dir)) {
                if let Some(other) = receipt(root, f)? {
                    for x in other.record.files {
                        paths.insert(key(&root.join(x.path)));
                    }
                }
            }
        }
    }
    Ok(paths)
}

pub(super) fn obsolete(
    root: &Path, before: &ArchiveRecord, written: &[PathBuf], anchors: &[PathBuf], hashes: &BTreeMap<String, String>,
    protected: &HashSet<String>, cancel: &dyn Fn() -> bool,
) -> Result<Vec<PathBuf>, DlError> {
    let mut result = Vec::new();
    let kept: HashSet<_> = written.iter().map(|path| key(path)).collect();
    let mut replaced_dirs = HashSet::new();
    for old in &before.files {
        let path = root.join(&old.path);
        if !valid_target(&old.path) || !anchors.contains(&path) {
            continue;
        }
        let Some(parent) = path.parent() else { continue };
        if replaced_dirs.contains(parent) {
            continue;
        }
        let Some(meta) = inspect(root, &path)? else { continue };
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
        let path = root.join(&old.path);
        let name = leaf_of(&old.path).to_ascii_lowercase();
        let library = name.ends_with(".dll") || name.ends_with(".dylib") || name.ends_with(".so")
            || name.rsplit_once(".so.").is_some_and(|(_, version)| {
                version.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            });
        if !library || !valid_target(&old.path) || protected.contains(&key(&path)) || kept.contains(&key(&path))
            || !path.parent().is_some_and(|dir| replaced_dirs.contains(dir)) {
            continue;
        }
        let Some(meta) = inspect(root, &path)? else { continue };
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
            fn GetFileInformationByHandleEx(handle: *mut std::ffi::c_void, class: i32, info: *mut FileStandardInfo, size: u32) -> i32;
        }
        let mut info = FileStandardInfo::default();
        let ok = unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), 1, &mut info, std::mem::size_of_val(&info) as u32) };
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
    let part = regular(root, &p.part)?;
    let manifest = regular(root, &done)?;
    let complete = manifest.is_some() && completed_offsets(&p.part, p.f.size).len() as u64 == p.f.size.div_ceil(CHUNK);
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
    Neighbor(PathBuf, String),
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
    tx: &mut Transaction, root: &Path, p: &Planned, source: &Source, cancel: &dyn Fn() -> bool,
) -> Result<(), DlError> {
    let f = p.f;
    let dest = root.join(f.dest_rel);
    let input = match source {
        Source::Active if !executable_copy_needed(&dest, f.dest_rel)? => None,
        Source::Active => Some(&dest),
        Source::Neighbor(path, _) => Some(path),
        Source::Part => Some(&p.part),
    };
    if let Some(input) = input {
        // Cache and neighbour inodes must remain independent of the published file, even on the same volume.
        let stage = tx.stage_path(&dest)?;
        fs::copy(input, &stage)?;
        verify_download(f, &stage, cancel, &|_| {}, 0, f.size)?;
        #[cfg(unix)]
        if f.dest_rel.starts_with("tools/") {
            make_executable(&stage)?;
        }
        tx.replace(&dest, &stage)?;
    }
    if is_program(f) && (input.is_some() || !receipt(root, f)?.is_some_and(|r| program_receipt(f, &r))) {
        save(tx, root, f, Receipt {
            archive: None,
            record: ArchiveRecord {
                sha256: f.sha256.into(), url: f.url.into(),
                files: vec![RecordedFile { path: f.dest_rel.into(), size: f.size }],
            },
            digests: BTreeMap::new(),
        })?;
    }
    Ok(())
}

struct Installation<'a> {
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
        let root = self.root;
        let f = p.f;
        (self.progress)(json!({ "stage": "download", "phase": "extract", "file": f.dest_rel, "msg": t!("setup-unpacking", file = f.dest_rel) }));
        checkpoint(self.cancel)?;
        let dir = tx.stage_path(&record_path(root, f))?.with_file_name("unpack");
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
            if !member(f, &path) {
                return Err(invalid(format!("unexpected archive member: {path}")));
            }
            #[cfg(all(windows, target_arch = "x86_64"))]
            if legacy_tcpp::pair_member(&path) {
                return Err(invalid(format!("archive overlaps legacy engine: {path}")));
            }
            let dest = root.join(&rel);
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
        if let Some(mut before) = receipt(root, f)?.filter(|r| {
            r.archive.as_deref() == Some(f.dest_rel) && r.record.sha256 != f.sha256 && !r.digests.is_empty()
        }) {
            // The old index cannot choose an engine directory. Only a pinned replacement
            // of this component's installed entry point can authorize library retirement.
            let archive = Path::new(f.dest_rel);
            let anchors: Vec<_> = written.iter().filter(|dest| {
                let Some(dir) = dest.parent() else { return false };
                if dir == root.join("models") || dir == root.join("tools") {
                    return false;
                }
                component.markers.iter().any(|m| root.join(m.rel) == **dest)
                    || component.markers.is_empty() && f.extract == Extract::Flat
                        && dest.file_name() == archive.file_stem() && dest.file_name() == dir.file_name()
            }).cloned().collect();
            let hashes = &before.digests;
            before.record.files.retain(|x| member(f, &x.path) && hashes.contains_key(&x.path));
            let protected = protect(root, self.all, f)?;
            for old in obsolete(root, &before.record, &written, &anchors, &before.digests, &protected, self.cancel)? {
                self.names.reserve(&old, false).map_err(invalid)?;
                tx.retire(&old)?;
            }
        }
        let _bytes = save(tx, root, f, Receipt {
            archive: Some(f.dest_rel.into()),
            record: ArchiveRecord { sha256: f.sha256.into(), url: f.url.into(), files },
            digests,
        })?;
        #[cfg(all(windows, target_arch = "x86_64"))]
        if legacy_tcpp::retire(self, tx, component, f, &written)? {
            self.migrations.insert(record_path(root, f), _bytes);
        }
        Ok(())
    }

    fn check_markers(&self, files: &[Planned], selected: &[&Component]) -> Result<(), DlError> {
        for p in files.iter().filter(|p| p.f.extract == Extract::Pick) {
            let dir = Path::new(p.f.dest_rel).parent().unwrap();
            for name in FFMPEG_PICK {
                let program = dir.join(name);
                if !self.prepared.keys().any(|s| key(Path::new(s)) == key(&program)) {
                    return Err(invalid(format!("missing program: {}", program.display())));
                }
            }
        }
        for m in selected.iter().flat_map(|c| c.markers) {
            if !self.prepared.get(m.rel).is_some_and(|size| m.expect == 0 || m.expect == *size) {
                return Err(invalid(format!("invalid prepared marker: {}", m.rel)));
            }
        }
        Ok(())
    }

    fn verify(&self, files: &[Planned], selected: &[&Component]) -> Result<(), DlError> {
        let root = self.root;
        let mut members = HashMap::new();
        for p in files {
            checkpoint(self.cancel)?;
            let f = p.f;
            if f.extract == Extract::None {
                verify_download(f, &root.join(f.dest_rel), self.cancel, self.progress, 0, f.size)?;
                if is_program(f) && !receipt(root, f)?.is_some_and(|r| program_receipt(f, &r)) {
                    return Err(invalid(format!("invalid program receipt: {}", f.dest_rel)));
                }
                members.insert(f.dest_rel.to_string(), f.size);
            } else {
                let r = receipt(root, f)?.ok_or_else(|| invalid(format!("missing receipt: {}", f.dest_rel)))?;
                if !valid_archive(root, f, &r, self.cancel)? {
                    return Err(invalid(format!("invalid archive installation: {}", f.dest_rel)));
                }
                members.extend(r.record.files.into_iter().map(|x| (x.path, x.size)));
            }
        }
        if members != self.prepared {
            return Err(invalid("installation records changed during publication"));
        }
        for m in selected.iter().flat_map(|c| c.markers) {
            if !marker_ok(root, m) || executable_copy_needed(&root.join(m.rel), m.rel)? {
                return Err(invalid(format!("invalid installed marker: {}", m.rel)));
            }
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        for (path, expected) in &self.migrations {
            if regular(root, path)?.is_none() || !single_link(path)? || fs::read(path)? != *expected {
                return Err(invalid(format!("changed engine receipt: {}", path.display())));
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
    checkpoint(cancel)?;
    let selected = selection(all, ids);
    if selected.is_empty() {
        return Err(DlError::new("nothing_to_download", t!("downloads-nothing-to-download")));
    }
    #[cfg(all(test, windows, target_arch = "x86_64"))]
    let legacy_tcpp::TestRoot { repo_root, test_pins } = repo_root.into();
    let root = &std::path::absolute(repo_root)?;
    let mut reserved = HashSet::new();
    for f in all.iter().flat_map(|c| c.files) {
        reserved.insert(key(&root.join(f.dest_rel)));
        if is_program(f) || f.extract != Extract::None {
            reserved.insert(key(&record_path(root, f)));
        }
    }
    let mut install = Installation {
        root, all, names: Names::default(), prepared: HashMap::new(), reserved, cancel, progress,
        #[cfg(all(windows, target_arch = "x86_64"))]
        migrations: HashMap::new(),
        #[cfg(all(test, windows, target_arch = "x86_64"))]
        test_pins,
    };
    let files = plan(root, &selected, &mut install.names)?;
    let selected_ids: Vec<String> = selected.iter().map(|c| c.id.to_string()).collect();
    let _claim = claim(&selected_ids, cancel, &|| {
        progress(json!({ "stage": "download", "phase": "waiting", "msg": t!("setup-waiting-other") }))
    })?;
    checkpoint(cancel)?;
    let mut tx = Transaction::begin(root, &root.join("models"))?;
    let mut sources = Vec::new();
    let mut downloads = Vec::new();
    let mut need = 0u64;
    for p in &files {
        checkpoint(cancel)?;
        let f = p.f;
        let dest = root.join(f.dest_rel);
        if f.extract == Extract::None {
            install.prepared.insert(f.dest_rel.to_owned(), f.size);
            if regular(root, &dest)?.is_some_and(|m| m.len() == f.size) {
                match verify_download(f, &dest, cancel, progress, 0, f.size) {
                    Ok(()) => {
                        if executable_copy_needed(&dest, f.dest_rel)? {
                            need = need.saturating_add(f.size);
                        }
                        sources.push(Source::Active);
                        continue;
                    }
                    Err(e) if e.code == "hash_mismatch" => tracing::warn!("{}", e.detail),
                    Err(e) => return Err(e),
                }
            }
        } else if let Some(r) = receipt(root, f)? {
            if valid_archive(root, f, &r, cancel)? {
                for x in r.record.files {
                    let path = root.join(&x.path);
                    install.prepared.insert(x.path.clone(), x.size);
                    install.names.reserve(&path, false).map_err(invalid)?;
                    #[cfg(unix)]
                    if executable_copy_needed(&path, &x.path)? {
                        ensure_space(root, x.size)?;
                        let copy = tx.stage_path(&path)?;
                        fs::copy(&path, &copy)?;
                        make_executable(&copy)?;
                        tx.replace(&path, &copy)?;
                    }
                }
                sources.push(Source::Active);
                continue;
            }
        }
        checkpoint(cancel)?;
        if !ready_part(root, p, cancel, progress)? {
            if f.extract == Extract::None {
                if let Some((path, app)) = neighbor(&dest, f.size) {
                    checkpoint(cancel)?;
                    let candidate = verify_download(f, &path, cancel, progress, 0, f.size);
                    checkpoint(cancel)?;
                    match candidate {
                        Ok(()) => {
                            need = need.saturating_add(f.size);
                            sources.push(Source::Neighbor(path, app));
                            continue;
                        }
                        Err(e) if e.code == CANCELLED => return Err(e),
                        Err(e) => tracing::warn!("{} from {app} rejected: {e}; downloading {}", path.display(), f.dest_rel),
                    }
                }
            }
            downloads.push(p);
        }
        need = need.saturating_add(preparation_space(root, f));
        sources.push(Source::Part);
    }
    ensure_space(root, need)?;
    if !downloads.is_empty() {
        checkpoint(cancel)?;
        download_parts(root, &selected, &downloads, cancel, progress)?;
        let total = downloads.iter().map(|p| p.f.size).fold(0u64, u64::saturating_add);
        let mut checked = 0u64;
        for p in downloads {
            checkpoint(cancel)?;
            if let Err(e) = verify_download(p.f, &p.part, cancel, progress, checked, total) {
                if matches!(e.code, "hash_mismatch" | "size_mismatch") {
                    discard_part(&p.part);
                }
                return Err(e);
            }
            checked = checked.saturating_add(p.f.size);
        }
    }
    for (p, source) in files.iter().zip(&sources) {
        checkpoint(cancel)?;
        if p.f.extract == Extract::None {
            prepare_direct(&mut tx, root, p, source, cancel)?;
        } else if matches!(source, Source::Part) {
            install.unpack(&mut tx, p, selected[p.ci])?;
        }
    }
    install.check_markers(&files, &selected)?;
    tx.commit(cancel, || {
        install.verify(&files, &selected).map_err(|e| {
            let kind = if e.code == CANCELLED { ErrorKind::Interrupted } else { ErrorKind::InvalidData };
            io::Error::new(kind, e.detail)
        })
    })?;
    for (p, source) in files.iter().zip(sources) {
        match source {
            Source::Active => {}
            Source::Part => discard_part(&p.part),
            Source::Neighbor(_, app) => {
                lock(taken()).insert(selected[p.ci].id.to_string(), app.clone());
                progress(json!({ "stage": "download", "phase": "taken", "file": p.f.dest_rel, "from": app,
                    "msg": t!("setup-taken-from", file = p.f.dest_rel, app = program_name(&app).to_string()) }));
            }
        }
    }
    Ok(completed(&selected))
}
