//! One writer per installation and shared component root. Readers need an external barrier.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Error, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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
}

fn lock_writer(service: &Path) -> io::Result<File> {
    directory(service, true)?;
    let lock = service.join(WRITER);
    regular(&lock)?;
    let writer = File::options().read(true).write(true).create(true).truncate(false).open(lock)?;
    writer.try_lock()?;
    Ok(writer)
}

impl Roots {
    fn open(data: &Path, models: &Path) -> io::Result<Self> {
        let data = std::path::absolute(data)?;
        let models = std::path::absolute(models)?;
        fs::create_dir_all(&data)?;
        let root = data.canonicalize()?;
        let control = root.join(SERVICE);
        let mut writers = vec![lock_writer(&control)?];

        let tools = root.join("tools");
        directory(&tools, true)?;
        let local = root.join("models");
        if metadata(&local)?.is_none() {
            directory(&local, true)?;
        }
        fs::create_dir_all(&models)?;
        let weights = models.canonicalize()?;
        let local_base = local.canonicalize()?;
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
        Ok(Self { control, areas, fingerprint: hash.finalize().into(), _writers: writers })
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

pub(crate) struct Transaction {
    roots: Roots,
    journal: Journal,
    previous: HashMap<Target, Option<State>>,
    sources: Vec<Option<String>>,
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
        let tx = Self { roots, journal, previous: HashMap::new(), sources: Vec::new(), next: 0, armed: true };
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
        checkpoint()?;
        self.journal.phase = Phase::Committed;
        self.journal.publish(&self.roots)
    }

    pub(crate) fn commit(mut self, cancel: &dyn Fn() -> bool, verify: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let result = self.apply(cancel, verify);
        self.armed = false;
        match (result, recover_locked(&self.roots)) {
            (Err(cause), Err(recovery)) => Err(Error::new(cause.kind(), format!("{cause}; recovery failed: {recovery}"))),
            (Ok(()), Err(e)) => Err(Error::new(e.kind(), format!("committed; cleanup failed: {e}"))),
            (result, Ok(())) => result,
        }
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        if self.armed {
            if let Err(e) = recover_locked(&self.roots) {
                tracing::error!("component transaction recovery failed: {e}");
            }
        }
    }
}
