//! One writer per installation and shared component root. Readers need an external barrier.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Error, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// Also included by path from speech-server's runtime updater.
#[path = "transaction/yo_backup.rs"]
mod yo_backup;

const SERVICE: &str = ".speech-txn";
const WRITER: &str = "writer.lock";
const JOURNAL: &str = "journal.json";
const PENDING: &str = "journal.tmp";

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, message.into())
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
fn link(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn link(meta: &Metadata) -> bool {
    meta.is_symlink()
}

fn directory(path: &Path, create: bool) -> io::Result<bool> {
    match metadata(path)? {
        Some(meta) if meta.is_dir() && !link(&meta) => Ok(true),
        Some(_) => Err(invalid(format!("not a private directory: {}", path.display()))),
        None if create => {
            match fs::create_dir(path) {
                Ok(()) => sync_dir(path.parent().unwrap())?,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
            directory(path, false)
        }
        None => Ok(false),
    }
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn regular(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(meta) if meta.is_file() && !link(&meta) => Ok(true),
        Some(_) => Err(invalid(format!("unsafe service file: {}", path.display()))),
    }
}

fn relative(path: &Path) -> io::Result<String> {
    let raw = path.to_str().ok_or_else(|| invalid("non-Unicode component path"))?;
    let raw = if cfg!(windows) { raw.replace('\\', "/") } else { raw.to_owned() };
    for name in raw.split('/') {
        let upper = name.to_uppercase();
        let stem = upper.split('.').next().unwrap().trim_end();
        if name.is_empty()
            || name.ends_with(['.', ' '])
            || name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            || name.chars().any(char::is_control)
            || upper == SERVICE.to_uppercase()
            || matches!(stem, "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$")
            || (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4 && stem.ends_with(char::is_numeric)
            || (cfg!(windows) && name.contains('~'))
        {
            return Err(invalid(format!("unsafe component path: {raw}")));
        }
    }
    Ok(raw)
}

// Check each ancestor before looking through it, even when the leaf does not exist.
fn resolve(base: &Path, rel: &str, create: bool) -> io::Result<PathBuf> {
    if relative(Path::new(rel))? != rel || !directory(base, false)? {
        return Err(invalid(format!("invalid component path: {rel}")));
    }
    let mut path = base.to_owned();
    let mut parts = rel.split('/').peekable();
    while let Some(name) = parts.next() {
        path.push(name);
        if parts.peek().is_some() && !directory(&path, create)? {
            return Ok(base.join(rel));
        }
    }
    Ok(path)
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
struct Target {
    area: usize,
    rel: String,
}

struct Area {
    base: PathBuf,
    aliases: Vec<PathBuf>,
}

struct Roots {
    control: PathBuf,
    areas: Vec<Area>,
    fingerprint: [u8; 32],
    _writers: Vec<File>,
    parents: Vec<PathBuf>,
}

fn lock_writer(service: &Path) -> io::Result<File> {
    directory(service, true)?;
    let lock = service.join(WRITER);
    regular(&lock)?;
    let writer = File::options().read(true).write(true).create(true).truncate(false).open(lock)?;
    writer.try_lock()?;
    Ok(writer)
}

// An external profile can name another installation's models directly, even
// while that directory is absent between two renames. Claim its control file
// before create_dir_all, not just the file inside the tree that can move.
fn claim_parent(path: &Path, parents: &mut Vec<PathBuf>, writers: &mut Vec<File>, create: bool) -> io::Result<()> {
    let Some(parent) = path.parent() else { return Ok(()) };
    if !create && metadata(&parent.join(SERVICE).join(WRITER))?.is_none() {
        return Ok(());
    }
    let base = parent.canonicalize()?;
    if !parents.contains(&base) {
        writers.push(lock_writer(&base.join(SERVICE))?);
        parents.push(base);
    }
    Ok(())
}

impl Roots {
    fn open(data: &Path, models: &Path) -> io::Result<Self> {
        let data = std::path::absolute(data)?;
        let models = std::path::absolute(models)?;
        fs::create_dir_all(&data)?;
        let root = data.canonicalize()?;
        let control = root.join(SERVICE);
        let mut writers = vec![lock_writer(&control)?];
        let mut parents = vec![root.clone()];

        let tools = root.join("tools");
        directory(&tools, true)?;
        let local = root.join("models");
        if metadata(&local)?.is_none() {
            directory(&local, true)?;
        }
        claim_parent(&models, &mut parents, &mut writers, false)?;
        fs::create_dir_all(&models)?;
        let weights = models.canonicalize()?;
        let local_base = local.canonicalize()?;
        claim_parent(&weights, &mut parents, &mut writers, false)?;
        claim_parent(&local_base, &mut parents, &mut writers, false)?;
        if local_base != weights && !directory(&local, false)? {
            return Err(invalid("unapproved models junction"));
        }
        let mut areas = vec![
            Area { base: tools, aliases: vec![data.join("tools")] },
            Area { base: local_base, aliases: vec![data.join("models"), local] },
        ];
        if areas[1].base == weights {
            areas[1].aliases.push(models);
        } else {
            areas.push(Area { base: weights, aliases: vec![models] });
        }
        let mut hash = Sha256::new();
        hash.update(root.as_os_str().as_encoded_bytes());
        for (i, area) in areas.iter().enumerate() {
            if !directory(&area.base, false)?
                || area.base.starts_with(&control)
                || areas[..i].iter().any(|other| area.base.starts_with(&other.base) || other.base.starts_with(&area.base))
            {
                return Err(invalid("overlapping or invalid component roots"));
            }
            // No wait while holding another root: a conflict releases every acquired handle.
            writers.push(lock_writer(&area.base.join(SERVICE))?);
            hash.update([0]);
            hash.update(area.base.as_os_str().as_encoded_bytes());
        }
        Ok(Self { control, areas, fingerprint: hash.finalize().into(), _writers: writers, parents })
    }

    fn target(&self, path: &Path) -> io::Result<Target> {
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return Err(invalid(format!("invalid target: {}", path.display())));
        }
        for (area, root) in self.areas.iter().enumerate() {
            for base in std::iter::once(&root.base).chain(&root.aliases) {
                if let Ok(rel) = path.strip_prefix(base) {
                    return Ok(Target { area, rel: relative(rel)? });
                }
            }
        }
        Err(invalid(format!("outside component roots: {}", path.display())))
    }

    fn base(&self, area: usize) -> io::Result<&Path> {
        self.areas.get(area).map(|a| a.base.as_path()).ok_or_else(|| invalid("unknown component root"))
    }

    fn active(&self, target: &Target, create: bool) -> io::Result<PathBuf> {
        resolve(self.base(target.area)?, &target.rel, create)
    }

    fn workspace_name(&self, id: &str) -> String {
        let digest = Sha256::new().chain_update(self.fingerprint).chain_update(id).finalize();
        digest[..16].iter().map(|byte| format!("{byte:02x}")).collect()
    }

    // A workspace outlives its OS lock on crash. Only the owning profile's journal
    // can account for it; never use a foreign path to locate or recover that journal.
    fn check_workspaces(&self, journal: Option<&Journal>) -> io::Result<()> {
        let expected = journal.map(|j| self.workspace_name(&j.id));
        for area in &self.areas {
            let service = area.base.join(SERVICE);
            if !directory(&area.base, false)? || !directory(&service, false)? {
                return Err(invalid(format!("missing component service: {}", service.display())));
            }
            for entry in fs::read_dir(&service)? {
                let name = entry?.file_name();
                if name != WRITER && !expected.as_ref().is_some_and(|own| name == own.as_str()) {
                    return Err(Error::new(ErrorKind::WouldBlock, format!("unresolved component transaction: {}", service.display())));
                }
            }
        }
        Ok(())
    }

    fn workspace(&self, area: usize, id: &str, create: bool) -> io::Result<PathBuf> {
        let base = self.base(area)?;
        let service = base.join(SERVICE);
        let work = service.join(self.workspace_name(id));
        if directory(base, false)? && directory(&service, create)? {
            directory(&work, create)?;
        }
        Ok(work)
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
enum State {
    File { size: u64, modified: std::time::SystemTime, digest: [u8; 32] },
    Link(String),
}

fn snapshot(path: &Path, sync: bool) -> io::Result<Option<State>> {
    let Some(meta) = metadata(path)? else { return Ok(None) };
    #[cfg(unix)]
    if meta.is_symlink() {
        let name = relative(&fs::read_link(path)?)?;
        if name.contains('/') {
            return Err(invalid("non-local library link"));
        }
        return Ok(Some(State::Link(name)));
    }
    if link(&meta) || !meta.is_file() {
        return Err(invalid(format!("not a component file: {}", path.display())));
    }
    let mut file = File::options().read(true).write(sync && cfg!(windows)).open(path)?;
    if sync {
        file.sync_all()?;
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(Some(State::File { size: meta.len(), modified: meta.modified()?, digest: hash.finalize().into() }))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    target: Target,
    old: Option<State>,
    new: Option<State>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
enum Phase {
    Staging,
    Applying,
    Committed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    id: String,
    roots: [u8; 32],
    phase: Phase,
    changes: Vec<Change>,
}

fn distinct(changes: &[Change], target: &Target) -> io::Result<()> {
    let path = PathBuf::from(target.rel.to_uppercase());
    for change in changes.iter().filter(|c| c.target.area == target.area) {
        let other = PathBuf::from(change.target.rel.to_uppercase());
        if path.starts_with(&other) || other.starts_with(&path) {
            return Err(invalid(format!("overlapping targets: {}", target.rel)));
        }
    }
    Ok(())
}

impl Journal {
    fn validate(&self, roots: &Roots) -> io::Result<()> {
        if self.roots != roots.fingerprint || self.id.len() != 32 || !self.id.bytes().all(|c| c.is_ascii_hexdigit())
            || self.phase == Phase::Staging && !self.changes.is_empty()
        {
            return Err(invalid("invalid component journal or changed roots"));
        }
        for (i, change) in self.changes.iter().enumerate() {
            let target = &change.target;
            roots.base(target.area)?;
            if relative(Path::new(&target.rel))? != target.rel {
                return Err(invalid("non-canonical journal target"));
            }
            distinct(&self.changes[..i], target)?;
            for (state, old) in [(&change.old, true), (&change.new, false)] {
                if let Some(State::Link(name)) = state {
                    if !cfg!(unix) || relative(Path::new(name))? != *name || name.contains('/') {
                        return Err(invalid("invalid library link"));
                    }
                    let sibling = Path::new(&target.rel).with_file_name(name);
                    if !self.changes.iter().any(|other| {
                        target.area == other.target.area && Path::new(&other.target.rel) == sibling
                            && matches!(if old { &other.old } else { &other.new }, Some(State::File { .. }))
                    }) {
                        return Err(invalid(format!("unverified library link: {}", target.rel)));
                    }
                }
            }
        }
        Ok(())
    }

    fn publish(&self, roots: &Roots) -> io::Result<()> {
        let dir = &roots.control;
        if !directory(dir, false)? {
            return Err(invalid("missing component control directory"));
        }
        let tmp = dir.join(PENDING);
        let path = dir.join(JOURNAL);
        regular(&path)?;
        let bytes = serde_json::to_vec(self)?;
        let mut file = File::create_new(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, path)?;
        sync_dir(dir)
    }
}

fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if metadata(to)?.is_some() {
        return Err(Error::new(ErrorKind::AlreadyExists, format!("unexpected file: {}", to.display())));
    }
    fs::rename(from, to).map_err(|e| Error::new(e.kind(), format!("{} -> {}: {e}", from.display(), to.display())))?;
    sync_dir(to.parent().unwrap())?;
    sync_dir(from.parent().unwrap())
}

fn unchanged(path: &Path, expected: &Option<State>) -> io::Result<()> {
    if snapshot(path, false)? != *expected {
        return Err(invalid(format!("component file changed: {}", path.display())));
    }
    Ok(())
}

fn rollback(roots: &Roots, journal: &Journal) -> io::Result<()> {
    for (i, change) in journal.changes.iter().enumerate().rev() {
        let work = roots.workspace(change.target.area, &journal.id, false)?;
        if !directory(&work, false)? {
            return Err(invalid(format!("missing backup directory: {}", work.display())));
        }
        let backup = work.join(format!("old-{i}"));
        let staged = work.join(format!("new-{i}"));
        let saved = metadata(&backup)?.is_some();
        let published = change.new.is_some() && metadata(&staged)?.is_none();
        if !saved && !published {
            continue;
        }
        if saved != change.old.is_some() {
            return Err(invalid(format!("inconsistent backup: {}", backup.display())));
        }
        if saved {
            unchanged(&backup, &change.old)?;
        }
        let active = roots.active(&change.target, false)?;
        // Moving back rather than deleting leaves a replayable state after either rename.
        if published {
            unchanged(&active, &change.new)?;
            move_file(&active, &staged)?;
        }
        if saved {
            move_file(&backup, &active)?;
        }
    }
    Ok(())
}

fn remove_private_tree(path: &Path) -> io::Result<()> {
    if !directory(path, false)? {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let child = entry?.path();
        let meta = fs::symlink_metadata(&child)?;
        if meta.is_dir() && !link(&meta) {
            remove_private_tree(&child)?;
        } else {
            fs::remove_file(&child)?;
        }
    }
    fs::remove_dir(path)
}

fn recover_locked(roots: &Roots) -> io::Result<()> {
    recover_with_parts(roots, &[])
}

fn recover_with_parts(roots: &Roots, parts: &[(PathBuf, PathBuf, PathBuf)]) -> io::Result<()> {
    let dir = &roots.control;
    if !directory(dir, false)? {
        return Err(invalid("missing component control directory"));
    }
    let tmp = dir.join(PENDING);
    if regular(&tmp)? {
        fs::remove_file(tmp)?;
    }
    let path = dir.join(JOURNAL);
    if !regular(&path)? {
        return roots.check_workspaces(None);
    }
    let mut journal: Journal = serde_json::from_slice(&fs::read(&path)?).map_err(|e| invalid(format!("{}: {e}", path.display())))?;
    journal.validate(roots)?;
    roots.check_workspaces(Some(&journal))?;
    if journal.phase == Phase::Applying {
        rollback(roots, &journal)?;
        // Cleanup can itself be interrupted. Never infer publication from a deleted staging file.
        journal.phase = Phase::Staging;
        journal.changes.clear();
        journal.publish(roots)?;
    }
    if journal.phase == Phase::Staging {
        for (part, stage, pending) in parts {
            let from = if regular(stage)? { stage } else { pending };
            if regular(from)? && metadata(part)?.is_none() {
                move_file(from, part)?;
            }
        }
    }
    for area in 0..roots.areas.len() {
        remove_private_tree(&roots.workspace(area, &journal.id, false)?)?;
        sync_dir(&roots.base(area)?.join(SERVICE))?;
    }
    fs::remove_file(path)?;
    sync_dir(dir)
}

pub(crate) fn recover(data_root: &Path, models_root: &Path) -> io::Result<()> {
    recover_locked(&Roots::open(data_root, models_root)?)
}

/// A change of roots cannot leave a journal bound to the pre-move fingerprint.
/// Only open handles survive recovery; dropping them never resolves paths again.
pub struct MoveWriter {
    roots: Roots,
    source: File,
    staged: Option<File>,
}

impl MoveWriter {
    /// Import sources are relative to the chosen directory; destinations always belong to the profile.
    pub(crate) fn commit_generation(
        data: &Path, models: &Path, expected: Option<&[u8]>, index: &[u8],
        copies: &[(PathBuf, PathBuf, String)], receipts: &[(PathBuf, Vec<u8>)],
        import_root: Option<&Path>,
        digest_file: impl Fn(&Path) -> io::Result<Option<String>>,
        verify: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let mut tx = Transaction::begin(data, models)?;
        // The writer covers the configured library, but selection and private copies belong to the profile.
        let base = std::path::absolute(data)?.join("models/.speech-generations");
        let pointer = base.join("index.json");
        let checked = tx.roots.active(&tx.roots.target(&pointer)?, false)?;
        let current = match metadata(&checked)? {
            Some(meta) if meta.is_file() && !link(&meta) => Some(fs::read(checked)?),
            Some(_) => return Err(invalid("unsafe generation index")),
            None => None,
        };
        if current.as_deref() != expected {
            return Err(invalid("generation selection changed"));
        }
        for (source, relative, digest) in copies {
            let target = base.join(relative);
            let staged = tx.stage_path(&target)?;
            let source = match import_root {
                Some(folder) => resolve(folder, &self::relative(source)?, false)?,
                None => tx.roots.active(&tx.roots.target(&std::path::absolute(source)?)?, false)?,
            };
            if !metadata(&source)?.is_some_and(|m| m.is_file() && !link(&m)) {
                return Err(invalid("unsafe generation source"));
            }
            fs::copy(source, &staged)?;
            if digest_file(&staged)?.as_ref() != Some(digest) {
                return Err(invalid("generation pin mismatch"));
            }
            tx.replace(&target, &staged)?;
        }
        for (relative, bytes) in receipts {
            let target = base.join(relative);
            let staged = tx.stage_path(&target)?;
            fs::write(&staged, bytes)?;
            tx.replace(&target, &staged)?;
        }
        let staged = tx.stage_path(&pointer)?;
        fs::write(&staged, index)?;
        tx.replace(&pointer, &staged)?;
        tx.commit(&|| false, verify)
    }

    pub fn stored_identity(path: &Path) -> io::Result<String> {
        let service = path.join(SERVICE);
        let lock = service.join(WRITER);
        if !directory(path, false)? || !directory(&service, false)? || !regular(&lock)? {
            return Err(invalid(format!("missing storage identity: {}", path.display())));
        }
        file_id(&File::open(lock)?)
    }

    pub fn claim(data: &Path) -> io::Result<Self> {
        let mut roots = Roots::open(data, &data.join("models"))?;
        recover_locked(&roots)?;
        // The local profile has two areas, tools followed by models.
        let source = roots._writers.pop().unwrap();
        Ok(Self { roots, source, staged: None })
    }

    pub fn protect_home(&mut self, home: &Path) -> io::Result<()> {
        claim_parent(&home.join("models"), &mut self.roots.parents, &mut self.roots._writers, true)?;
        for entry in fs::read_dir(home.join(SERVICE))? {
            if entry?.file_name() != WRITER {
                return Err(Error::new(ErrorKind::WouldBlock, "unresolved destination transaction"));
            }
        }
        Ok(())
    }

    pub fn create_stage(&mut self, path: &Path) -> io::Result<()> {
        if self.staged.is_some() || !self.roots.parents.contains(&path.parent().ok_or_else(|| invalid("no parent"))?.canonicalize()?) {
            return Err(invalid("unprotected storage staging path"));
        }
        fs::create_dir(path)?;
        self.staged = Some(lock_writer(&path.join(SERVICE))?);
        Ok(())
    }

    pub fn verify(&self, path: &Path, staged: bool) -> io::Result<()> {
        if self.identity(staged)? != Self::stored_identity(path)? {
            return Err(invalid(format!("storage identity changed: {}", path.display())));
        }
        for entry in fs::read_dir(path.join(SERVICE))? {
            if entry?.file_name() != WRITER {
                return Err(Error::new(ErrorKind::WouldBlock, "unexpected storage workspace"));
            }
        }
        Ok(())
    }

    pub fn identity(&self, staged: bool) -> io::Result<String> {
        file_id(if staged {
            self.staged.as_ref().ok_or_else(|| invalid("no staging writer"))?
        } else {
            &self.source
        })
    }

    pub fn rename_area(&self, from: &Path, to: &Path, staged: bool) -> io::Result<()> {
        self.verify(from, staged)?;
        for path in [from, to] {
            let parent = path.parent().ok_or_else(|| invalid("missing storage parent"))?.canonicalize()?;
            if !self.roots.parents.contains(&parent) {
                return Err(invalid("storage parent changed"));
            }
        }
        if metadata(to)?.is_some() {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("occupied storage path: {}", to.display())));
        }
        #[cfg(unix)]
        return fs::rename(from, to);
        #[cfg(windows)]
        {
            // Windows can refuse a directory rename with an open descendant.
            // Move the still-locked file itself under the locked parent. Both
            // parents exclude even a profile that names the temporarily absent root.
            let lock = |path: &Path| path.join(SERVICE).join(WRITER);
            let nonce = RandomState::new().build_hasher().finish();
            let parked = from.parent().unwrap().join(SERVICE).join(format!("moving-{nonce:016x}"));
            move_file(&lock(from), &parked)?;
            if let Err(cause) = fs::rename(from, to) {
                move_file(&parked, &lock(from)).map_err(|e| Error::other(format!("{cause}; restore writer failed: {e}")))?;
                return Err(cause);
            }
            if let Err(cause) = move_file(&parked, &lock(to)) {
                move_file(to, from).and_then(|_| move_file(&parked, &lock(from)))
                    .map_err(|e| Error::other(format!("{cause}; restore storage failed: {e}")))?;
                return Err(cause);
            }
            Ok(())
        }
    }

    pub fn retire_empty(self, path: &Path, staged: bool) -> io::Result<()> {
        self.verify(path, staged)?;
        let service = path.join(SERVICE);
        for entry in fs::read_dir(path)? {
            if entry?.file_name() != SERVICE {
                return Err(invalid(format!("unexpected files in {}", path.display())));
            }
        }
        // Only the retired handle closes. The live area and both parent
        // writers remain claimed until the old directory is gone.
        if staged {
            drop(self.staged);
        } else {
            drop(self.source);
        }
        fs::remove_file(service.join(WRITER))?;
        fs::remove_dir(service)?;
        fs::remove_dir(path)
    }
}

#[cfg(unix)]
fn file_id(file: &File) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    if meta.nlink() != 1 {
        return Err(invalid("aliased storage lock"));
    }
    Ok(format!("{}:{}", meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn file_id(file: &File) -> io::Result<String> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Default)]
    struct FileInfo {
        attributes_and_times: [u32; 7],
        volume: u32,
        size: [u32; 2],
        links: u32,
        index: [u32; 2],
    }
    extern "system" {
        fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut FileInfo) -> i32;
    }
    let mut info = FileInfo::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(Error::last_os_error());
    }
    if info.links != 1 {
        return Err(invalid("aliased storage lock"));
    }
    Ok(format!("{}:{}:{}", info.volume, info.index[0], info.index[1]))
}

pub(crate) struct Transaction {
    roots: Roots,
    journal: Journal,
    previous: HashMap<Target, Option<State>>,
    sources: Vec<Option<String>>,
    parts: Vec<(PathBuf, PathBuf, PathBuf)>,
    next: usize,
    armed: bool,
}

impl Transaction {
    pub(crate) fn begin(data_root: &Path, models_root: &Path) -> io::Result<Self> {
        let roots = Roots::open(data_root, models_root)?;
        recover_locked(&roots)?;
        let random = || RandomState::new().build_hasher().finish();
        let id = format!("{:016x}{:016x}", random(), random());
        let journal = Journal { id, roots: roots.fingerprint, phase: Phase::Staging, changes: Vec::new() };
        journal.publish(&roots)?;
        let tx = Self { roots, journal, previous: HashMap::new(), sources: Vec::new(), parts: Vec::new(), next: 0, armed: true };
        for area in 0..tx.roots.areas.len() {
            tx.roots.workspace(area, &tx.journal.id, true)?;
        }
        Ok(tx)
    }

    fn remember(&mut self, target: &Target) -> io::Result<()> {
        let path = self.roots.active(target, false)?;
        if !self.previous.contains_key(target) {
            self.previous.insert(target.clone(), snapshot(&path, false)?);
        }
        Ok(())
    }

    pub(crate) fn stage_path(&mut self, target: &Path) -> io::Result<PathBuf> {
        let dest = self.roots.target(target)?;
        self.remember(&dest)?;
        let stage = self.roots.workspace(dest.area, &self.journal.id, true)?.join("stage");
        directory(&stage, true)?;
        let slot = stage.join(self.next.to_string());
        self.next += 1;
        fs::create_dir(&slot)?;
        Ok(slot.join(target.file_name().unwrap()))
    }

    pub(crate) fn stage_download(&mut self, target: &Path, part: &Path, stage: &Path) -> io::Result<()> {
        let dest = self.roots.target(target)?;
        let work = self.roots.workspace(dest.area, &self.journal.id, false)?;
        let pending = work.join(format!("new-{}", self.journal.changes.len()));
        self.parts.push((part.to_owned(), stage.to_owned(), pending));
        move_file(part, stage)
    }

    pub(crate) fn replace(&mut self, target: &Path, staged: &Path) -> io::Result<()> {
        let dest = self.roots.target(target)?;
        distinct(&self.journal.changes, &dest)?;
        let stage = self.roots.workspace(dest.area, &self.journal.id, false)?.join("stage");
        let rel = relative(staged.strip_prefix(&stage).map_err(|_| invalid("foreign staging path"))?)?;
        if self.sources.iter().zip(&self.journal.changes).any(|(source, change)| {
            change.target.area == dest.area && source.as_ref().is_some_and(|other| other.to_uppercase() == rel.to_uppercase())
        }) {
            return Err(invalid("duplicate staging path"));
        }
        let path = resolve(&stage, &rel, false)?;
        let state = snapshot(&path, true)?.ok_or_else(|| invalid(format!("missing staged file: {}", path.display())))?;
        self.remember(&dest)?;
        let old = self.previous[&dest].clone();
        if yo_backup::is_dictionary(&self.roots, &dest) {
            if let Some(previous) = &old {
                let spec = yo_backup::file_spec()?;
                yo_backup::preserve(self, &dest, previous, &state, spec)?;
            }
        }
        self.journal.changes.push(Change { target: dest, old, new: Some(state) });
        self.sources.push(Some(rel));
        Ok(())
    }

    pub(crate) fn retire(&mut self, target: &Path) -> io::Result<()> {
        let dest = self.roots.target(target)?;
        distinct(&self.journal.changes, &dest)?;
        self.remember(&dest)?;
        let old = self.previous[&dest].clone();
        self.roots.workspace(dest.area, &self.journal.id, true)?;
        self.journal.changes.push(Change { target: dest, old, new: None });
        self.sources.push(None);
        Ok(())
    }

    fn apply(&mut self, cancel: &dyn Fn() -> bool, verify: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let checkpoint = || {
            if cancel() {
                Err(Error::new(ErrorKind::Interrupted, "component update cancelled"))
            } else {
                Ok(())
            }
        };
        checkpoint()?;
        self.journal.phase = Phase::Applying;
        self.journal.validate(&self.roots)?;
        for (i, change) in self.journal.changes.iter().enumerate() {
            checkpoint()?;
            let work = self.roots.workspace(change.target.area, &self.journal.id, false)?;
            if let Some(source) = &self.sources[i] {
                let staged = resolve(&work.join("stage"), source, false)?;
                move_file(&staged, &work.join(format!("new-{i}")))?;
            }
        }
        self.journal.publish(&self.roots)?;
        for (i, change) in self.journal.changes.iter().enumerate() {
            checkpoint()?;
            let work = self.roots.workspace(change.target.area, &self.journal.id, false)?;
            let staged = work.join(format!("new-{i}"));
            if change.new.is_some() {
                unchanged(&staged, &change.new)?;
            }
            let active = self.roots.active(&change.target, change.new.is_some())?;
            unchanged(&active, &change.old)?;
            if change.old.is_some() {
                move_file(&active, &work.join(format!("old-{i}")))?;
            }
            if change.new.is_some() {
                move_file(&staged, &active)?;
            }
        }
        checkpoint()?;
        verify()?;
        yo_backup::verify(self)?;
        checkpoint()?;
        self.journal.phase = Phase::Committed;
        self.journal.publish(&self.roots)
    }

    pub(crate) fn commit(mut self, cancel: &dyn Fn() -> bool, verify: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let result = self.apply(cancel, verify);
        self.armed = false;
        match (result, recover_with_parts(&self.roots, &self.parts)) {
            (Err(cause), Err(recovery)) => Err(Error::new(cause.kind(), format!("{cause}; recovery failed: {recovery}"))),
            (Ok(()), Err(e)) => Err(Error::new(e.kind(), format!("committed; cleanup failed: {e}"))),
            (result, Ok(())) => result,
        }
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        if self.armed {
            if let Err(e) = recover_with_parts(&self.roots, &self.parts) {
                tracing::error!("component transaction recovery failed: {e}");
            }
        }
    }
}

#[cfg(test)]
mod move_tests {
    use super::*;

    #[test]
    fn shared_writers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("profile");
        let models = root.join("models");
        let other = tmp.path().join("other");
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        let stage = home.join("stage");
        let mut guard = MoveWriter::claim(&root).unwrap();
        guard.protect_home(&home).unwrap();
        guard.create_stage(&stage).unwrap();
        guard.verify(&models, false).unwrap();
        guard.verify(&stage, true).unwrap();
        for (data, area) in [(&root, &models), (&other, &models), (&other, &stage)] {
            assert_eq!(Transaction::begin(data, area).err().unwrap().kind(), ErrorKind::WouldBlock);
            assert!(!data.join(SERVICE).join(JOURNAL).exists());
            assert_eq!(fs::read_dir(area.join(SERVICE)).unwrap().count(), 1);
        }
        std::thread::spawn(move || drop(guard)).join().unwrap();
        drop(Transaction::begin(&other, &models).unwrap());
        let busy = Transaction::begin(&other, &stage).unwrap();
        let mut guard = MoveWriter::claim(&root).unwrap();
        assert_eq!(guard.protect_home(&home).unwrap_err().kind(), ErrorKind::WouldBlock);
        drop(guard);
        drop(busy);
        drop(Transaction::begin(&root, &models).unwrap());
        drop(Transaction::begin(&other, &stage).unwrap());
    }

    #[test]
    fn conflict_preserves_backup() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        let mut tx = Transaction::begin(root.path(), &models).unwrap();
        let file = models.join("file");
        fs::write(&file, b"old").unwrap();
        tx.retire(&file).unwrap();
        tx.journal.phase = Phase::Applying;
        tx.journal.publish(&tx.roots).unwrap();
        let backup = tx.roots.workspace(1, &tx.journal.id, false).unwrap().join("old-0");
        fs::rename(&file, &backup).unwrap();
        fs::write(&file, b"other").unwrap();
        tx.armed = false;
        drop(tx);
        assert!(MoveWriter::claim(root.path()).is_err());
        assert!(root.path().join(SERVICE).join(JOURNAL).exists());
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        assert_eq!(fs::read(&file).unwrap(), b"other");
        fs::remove_file(&file).unwrap();
        let guard = MoveWriter::claim(root.path()).unwrap();
        assert_eq!(fs::read(file).unwrap(), b"old");
        assert!(!root.path().join(SERVICE).join(JOURNAL).exists());
        drop(guard);
        drop(Transaction::begin(root.path(), &models).unwrap());
    }
}
