use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicU64, Ordering};

use super::payload::{Payload, RUNTIME};
use super::wide;
use crate::layout::{Layout, Resources};

const APP: &str = "Speech Studio Standalone";
const OPEN_REPARSE: u32 = 0x00200000;
const BACKUP_SEMANTICS: u32 = 0x02000000;

#[link(name = "kernel32")]
extern "system" {
    fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    fn GetFileInformationByHandleEx(file: isize, class: u32, data: *mut StandardInfo, size: u32) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct StandardInfo {
    allocated: i64,
    end: i64,
    links: u32,
    deleting: u8,
    directory: u8,
}

fn check_handle(file: &File, path: &Path, directory: bool) -> io::Result<()> {
    let meta = file.metadata()?;
    if meta.file_attributes() & 0x400 != 0 || meta.is_dir() != directory {
        return Err(io::Error::other(format!("Redirected path or wrong type: {}", path.display())));
    }
    if !directory {
        let mut info = StandardInfo::default();
        let size = std::mem::size_of::<StandardInfo>() as u32;
        if unsafe { GetFileInformationByHandleEx(file.as_raw_handle() as isize, 1, &mut info, size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.links != 1 {
            return Err(io::Error::other(format!("Linked file: {}", path.display())));
        }
    }
    Ok(())
}

fn guard_directory(dir: &Path, create: bool, guards: &mut Vec<File>) -> io::Result<()> {
    if create {
        match fs::create_dir(dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            result => result?,
        }
    }
    // No FILE_SHARE_DELETE: the checked parent must stay put while opening its children.
    let file = File::options().read(true).share_mode(3)
        .custom_flags(OPEN_REPARSE | BACKUP_SEMANTICS).open(dir)?;
    check_handle(&file, dir, true)?;
    guards.push(file);
    Ok(())
}

fn guard_file(path: &Path, expected: &[u8]) -> io::Result<File> {
    let mut file = File::options().read(true).share_mode(1).custom_flags(OPEN_REPARSE).open(path)?;
    check_handle(&file, path, false)?;
    let mut bytes = Vec::new();
    if file.metadata()?.len() == expected.len() as u64 {
        file.read_to_end(&mut bytes)?;
    }
    if bytes != expected {
        return Err(io::Error::new(ErrorKind::InvalidData, format!("Damaged resource: {}", path.display())));
    }
    Ok(file)
}

fn directories(payload: &Payload<'_>) -> BTreeSet<PathBuf> {
    payload.files.iter().flat_map(|(name, _)| {
        Path::new(name).ancestors().skip(1).filter(|p| !p.as_os_str().is_empty()).map(Path::to_owned)
    }).collect()
}

fn verify_tree(root: &Path, payload: &Payload<'_>) -> io::Result<Vec<File>> {
    let mut guards = Vec::new();
    let mut dirs = directories(payload);
    dirs.insert(PathBuf::new());
    let mut entries = 0;
    for relative in &dirs {
        let path = if relative.as_os_str().is_empty() { root.to_owned() } else { root.join(relative) };
        guard_directory(&path, false, &mut guards)?;
        for entry in fs::read_dir(path)? {
            entry?;
            entries += 1usize;
        }
    }
    for (path, bytes) in &payload.files {
        guards.push(guard_file(&root.join(path), bytes)?);
    }
    if entries != dirs.len() - 1 + payload.files.len() {
        return Err(io::Error::new(ErrorKind::InvalidData, "Unexpected generation entries"));
    }
    Ok(guards)
}

fn temporary(parent: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    parent.join(format!(".pending-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::options().create_new(true).write(true).share_mode(0).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    // Unlike rename, MoveFileW never replaces an existing destination.
    if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn stage(parent: &Path, payload: &Payload<'_>) -> io::Result<PathBuf> {
    let root = loop {
        let candidate = temporary(parent);
        match fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let mut guards = Vec::new();
    guard_directory(&root, false, &mut guards)?;
    for dir in directories(payload) {
        guard_directory(&root.join(dir), true, &mut guards)?;
    }
    for (path, bytes) in &payload.files {
        write_new(&root.join(path), bytes)?;
    }
    verify_tree(&root, payload)?;
    Ok(root)
}

fn select(parent: &Path, payload: &Payload<'_>) -> io::Result<Resources> {
    for repair in 0..=u32::MAX {
        let root = if repair == 0 {
            parent.join(&payload.id)
        } else {
            parent.join(format!("{}-{repair}", payload.id))
        };
        match fs::symlink_metadata(&root) {
            Ok(_) => match verify_tree(&root, payload) {
                Ok(guards) => return Ok(Resources { root, _guards: guards }),
                Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotFound) => {
                    eprintln!("Standalone: {}: {e}; restoring separately", root.display());
                    continue;
                }
                Err(e) => return Err(e),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let pending = stage(parent, payload)?;
        match move_new(&pending, &root) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            result => result?,
        }
        let guards = verify_tree(&root, payload)?;
        return Ok(Resources { root, _guards: guards });
    }
    Err(io::Error::other("No available generation name"))
}

pub(super) fn publish(local: &Path, payload: &Payload<'_>) -> io::Result<(Layout, Resources)> {
    if !local.is_absolute() || local.components().any(|c| c == Component::ParentDir)
        || !matches!(local.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return Err(io::Error::other("LOCALAPPDATA must be an absolute local directory"));
    }
    let mut guards = Vec::new();
    for dir in local.ancestors().collect::<Vec<_>>().into_iter().rev() {
        guard_directory(dir, false, &mut guards)?;
    }
    let app = local.join(APP);
    guard_directory(&app, true, &mut guards)?;
    let lock_path = app.join("publish.lock");
    let lock = File::options().read(true).write(true).create(true).truncate(false)
        .share_mode(3).custom_flags(OPEN_REPARSE).open(&lock_path)?;
    check_handle(&lock, &lock_path, false)?;
    lock.lock()?;

    let generations = app.join("generations");
    guard_directory(&generations, true, &mut guards)?;
    let mut resources = select(&generations, payload)?;
    let data = app.join("data");
    guard_directory(&data, true, &mut guards)?;
    for name in ["models", "models/higgs-engine", "workspace", "temp", "webview-data"] {
        guard_directory(&data.join(name), true, &mut guards)?;
    }
    // Setup markers and child tools look in the data tree. The shell authenticates and loads
    // the kit from the immutable generation, never from these copies next to downloaded DLLs.
    for (path, bytes) in &payload.files {
        if path.starts_with(RUNTIME) {
            let dest = data.join(path);
            match fs::symlink_metadata(&dest) {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let tmp = temporary(&app);
                    write_new(&tmp, bytes)?;
                    move_new(&tmp, &dest)?;
                }
                Err(e) => return Err(e),
                Ok(_) => {}
            }
            guards.push(guard_file(&dest, bytes)?);
        }
    }
    resources._guards.extend(guards);
    Ok((Layout { server_root: data.clone(), state_root: data, redirect_temp: true }, resources))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::standalone::payload::{fixture, pack, verify, INDEX};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!("speech-065-{}-{label}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn first_start_repeat_and_recovery_leave_other_versions_and_projects_alone() {
        let scratch = Scratch::new("restore");
        let local = &scratch.0;
        let neighbor = local.join("Speech Studio/frontend/dist");
        fs::create_dir_all(&neighbor).unwrap();
        fs::write(neighbor.join("index.html"), b"installed").unwrap();
        let (bytes, id) = pack("1", fixture()).unwrap();
        let payload = verify(&bytes, "1", &id).unwrap();
        let (layout, first) = publish(local, &payload).unwrap();
        let project = layout.server_root.join("workspace/project");
        fs::write(&project, b"user").unwrap();
        assert!(layout.redirect_temp);
        assert!(!layout.server_root.join(INDEX).exists());
        assert_eq!(publish(local, &payload).unwrap().1.root, first.root);
        let original = first.root.clone();
        assert!(fs::write(original.join(INDEX), b"bad").is_err());
        drop(first);

        let mut other = fixture();
        other[1].1[0] ^= 1;
        let (next, next_id) = pack("1", other).unwrap();
        let next = verify(&next, "1", &next_id).unwrap();
        let (same_data, updated) = publish(local, &next).unwrap();
        assert_ne!(updated.root, original);
        assert_eq!(same_data.server_root, layout.server_root);
        verify_tree(&original, &payload).unwrap();
        let path = original.join(INDEX);
        let mut bad = fs::read(&path).unwrap();
        bad[0] ^= 1;
        fs::write(&path, &bad).unwrap();
        let (_, restored) = publish(local, &payload).unwrap();
        assert_ne!(restored.root, original);
        assert_eq!(fs::read(path).unwrap(), bad);
        verify_tree(&updated.root, &next).unwrap();
        assert_eq!(fs::read(project).unwrap(), b"user");
        assert_eq!(fs::read(neighbor.join("index.html")).unwrap(), b"installed");
    }

    #[test]
    fn concurrent_starts_and_abandoned_staging() {
        let scratch = Scratch::new("race");
        let local = &scratch.0;
        let (bytes, id) = pack("1", fixture()).unwrap();
        let payload = verify(&bytes, "1", &id).unwrap();
        let parent = local.join(APP).join("generations");
        fs::create_dir_all(parent.join(".pending-partial/frontend")).unwrap();
        let abandoned = stage(&parent, &payload).unwrap();
        fs::remove_file(abandoned.join(INDEX)).unwrap();
        assert!(verify_tree(&abandoned, &payload).is_err());
        let complete = stage(&parent, &payload).unwrap();
        std::thread::scope(|s| {
            let start = || publish(local, &payload).unwrap().1;
            let other = s.spawn(start);
            let mine = start();
            let theirs = other.join().unwrap();
            assert_eq!(mine.root, theirs.root);
            assert_ne!(mine.root, complete);
            assert_ne!(mine.root, abandoned);
        });
    }

    #[test]
    fn blocked_roots_and_linked_resources_are_not_written() {
        let scratch = Scratch::new("blocked");
        let local = &scratch.0;
        let (bytes, id) = pack("1", fixture()).unwrap();
        let payload = verify(&bytes, "1", &id).unwrap();
        let blocker = local.join("file");
        fs::write(&blocker, b"user").unwrap();
        assert!(publish(&blocker, &payload).is_err());
        assert!(publish(Path::new("relative"), &payload).is_err());
        let (_, resources) = publish(local, &payload).unwrap();
        let index = resources.root.join(INDEX);
        drop(resources);
        fs::remove_file(&index).unwrap();
        fs::hard_link(&blocker, &index).unwrap();
        assert!(publish(local, &payload).is_err());
        assert_eq!(fs::read(blocker).unwrap(), b"user");
    }
}
