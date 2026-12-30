//! Producer evidence for the unmodified, pinned voxr examples. boostr 0.15
//! writes ".<output>.tmp-<pid>-<serial>", closes it, then atomically renames
//! it. Arm before spawn; pin each new output while that child is still alive.
//! The independent FORMAT pass reads files *after* exit. It cannot ask this
//! observer to sign a file, digest or checkpoint of its choosing.
use super::{Error, Result};
use crate::voices::voxcpm_adapter::{Provenance, RunContext};
use std::path::Path;
use std::process::{Child, Command};

pub(crate) struct Producer {
    key: [u8; 32],
    nonce: [u8; 16],
    run: RunContext,
    #[cfg(windows)]
    observer: Option<std::thread::JoinHandle<Result<monitor::Sequence>>>,
}

impl Producer {
    pub(crate) fn new(key: [u8; 32], run: &RunContext, nonce: [u8; 16]) -> Self {
        Self {
            key, nonce, run: run.clone(),
            #[cfg(windows)]
            observer: None,
        }
    }

    #[cfg(windows)]
    pub(super) fn spawn(&mut self, dir: &Path, command: Command) -> Result<Child> {
        use std::os::windows::io::AsHandle;
        use std::sync::mpsc;
        if self.observer.is_some() || self.run.epochs == 0 {
            return Err(Error::Validation);
        }
        let dir = dir.to_owned();
        let epochs = self.run.epochs;
        let (ready, armed) = mpsc::sync_channel(0);
        let (sender, spawned) = mpsc::sync_channel(0);
        let task = std::thread::Builder::new().name("voxr-output".into()).spawn(move || {
            let reader = monitor::arm(&dir).map_err(|_| Error::Output)?;
            ready.send(()).map_err(|_| Error::Spawn(std::io::ErrorKind::Interrupted))?;
            let (pid, handle) = spawned.recv().map_err(|_| Error::Validation)?;
            monitor::observe(&dir, reader, pid, handle, epochs).map_err(|_| Error::Validation)
        }).map_err(|e| Error::Spawn(e.kind()))?;
        self.observer = Some(task);
        armed.recv().map_err(|_| Error::Output)?;
        let mut child = super::spawn(command)?;
        if child.as_handle().try_clone_to_owned().ok().is_none_or(|handle| sender.send((child.id(), handle)).is_err()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Output);
        }
        Ok(child)
    }

    #[cfg(not(windows))]
    pub(super) fn spawn(&mut self, _: &Path, _: Command) -> Result<Child> {
        Err(Error::Component)
    }

    #[cfg(windows)]
    pub(crate) fn finish(mut self, prefix: Option<u32>) -> Result<[u8; 32]> {
        let stream = self.observer.take().ok_or(Error::Validation)?.join().map_err(|_| Error::Event)??;
        let record = stream.record(self.run, prefix)?;
        let mut mac = blake3::Hasher::new_keyed(&self.key);
        mac.update(b"speech/voxcpm2/producer/v1\0");
        mac.update(&self.nonce);
        mac.update(&serde_json::to_vec(&record).map_err(|_| Error::Validation)?);
        Ok(*mac.finalize().as_bytes())
    }

    #[cfg(not(windows))]
    pub(crate) fn finish(self, _: Option<u32>) -> Result<[u8; 32]> { Err(Error::Component) }
}

#[cfg(windows)]
mod monitor {
    use super::*;
    use crate::platform::win_changes::Reader;
    use sha2::{Digest, Sha256};
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::windows::{fs::OpenOptionsExt, io::{AsRawHandle, OwnedHandle}};
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Threading::{WaitForMultipleObjects, WaitForSingleObject, INFINITE};

    const PRIMARY: &str = "adapter.safetensors";

    fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "unverified native output") }

    pub(super) fn arm(dir: &Path) -> io::Result<Reader> {
        let directory = File::options().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir)?;
        let reader = Reader::new(directory, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME)?;
        if std::fs::read_dir(dir)?.next().is_some() { return Err(invalid()); }
        Ok(reader)
    }

    #[derive(Default)]
    pub(super) struct Sequence {
        epochs: Vec<String>,
        primary: Option<(u32, String)>,
        pending: Option<String>,
        renaming: bool,
        serial: u32,
    }

    impl Sequence {
        fn event(&mut self, pid: u32, limit: u32, action: u32, name: &str,
                 capture: impl FnOnce() -> io::Result<String>) -> io::Result<bool> {
            let epoch = self.epochs.len() as u32;
            let next = format!("adapter.epoch{}.safetensors", epoch + 1);
            let allowed = |name: &str| (name == next && epoch < limit) ||
                (name == PRIMARY && epoch > 0 && self.primary.as_ref().is_none_or(|(n, _)| *n != epoch));
            match action {
                FILE_ACTION_ADDED if self.pending.is_none() => {
                    let suffix = format!(".tmp-{pid}-{}", self.serial);
                    let target = name.strip_prefix('.').and_then(|s| s.strip_suffix(&suffix)).ok_or_else(invalid)?;
                    if !allowed(target) { return Err(invalid()); }
                    self.pending = Some(name.into());
                    self.serial = self.serial.checked_add(1).ok_or_else(invalid)?;
                }
                FILE_ACTION_RENAMED_OLD_NAME if !self.renaming && self.pending.as_deref() == Some(name) => {
                    self.renaming = true;
                }
                FILE_ACTION_RENAMED_NEW_NAME if self.renaming && allowed(name) => {
                    if !self.pending.take().is_some_and(|tmp| tmp.starts_with(&format!(".{name}.tmp-"))) {
                        return Err(invalid());
                    }
                    self.renaming = false;
                    let digest = capture()?;
                    if name == PRIMARY { self.primary = Some((epoch, digest)); }
                    else { self.epochs.push(digest); }
                }
                // ReplaceFile can report deletion of the previous best just before the rename.
                FILE_ACTION_REMOVED if name == PRIMARY && self.primary.is_some()
                    && self.pending.as_ref().is_some_and(|s| s.starts_with(".adapter.safetensors.tmp-")) => {}
                FILE_ACTION_REMOVED if !self.renaming && self.pending.as_deref() == Some(name) => {
                    self.pending = None;
                }
                _ => return Err(invalid()),
            }
            Ok(true)
        }

        pub(super) fn record(mut self, run: RunContext, prefix: Option<u32>) -> Result<Provenance> {
            let count = prefix.unwrap_or(run.epochs);
            if count == 0 || count > run.epochs || count as usize > self.epochs.len() { return Err(Error::Validation); }
            let (best_epoch, primary_sha256) = if prefix.is_some() {
                self.epochs.truncate(count as usize);
                (None, String::new())
            } else {
                if self.renaming || self.pending.is_some() || count as usize != self.epochs.len() {
                    return Err(Error::Validation);
                }
                let (epoch, digest) = self.primary.ok_or(Error::Validation)?;
                if run.eval_rows == 0 && epoch != count { return Err(Error::Validation); }
                ((run.eval_rows > 0).then_some(epoch), digest)
            };
            Ok(Provenance { run, best_epoch, epoch_sha256: self.epochs, primary_sha256 })
        }
    }

    fn capture(dir: &Path, name: &str, process: &OwnedHandle) -> io::Result<String> {
        // The producer may replace its primary later. A read-only handle pins the
        // old file object, denying writes even if the next best replaces its name.
        let mut file = File::options().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(dir.join(name))?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: both handles are owned and live; info is initialized by the API.
        if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_TIMEOUT
            || unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0
            || info.nNumberOfLinks != 1 || (info.nFileSizeLow == 0 && info.nFileSizeHigh == 0)
        {
            return Err(invalid());
        }
        let mut digest = Sha256::new();
        let mut buf = vec![0; 128 * 1024];
        loop {
            let count = file.read(&mut buf)?;
            if count == 0 { break; }
            digest.update(&buf[..count]);
        }
        Ok(digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    }

    pub(super) fn observe(dir: &Path, mut reader: Reader, pid: u32, process: OwnedHandle, limit: u32)
        -> io::Result<Sequence>
    {
        let mut stream = Sequence::default();
        let handles = [reader.directory().as_raw_handle(), process.as_raw_handle()];
        loop {
            // SAFETY: one outstanding read on this directory and a duplicated
            // process handle, both owned by this thread for the entire wait.
            let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if result == WAIT_OBJECT_0 + 1 { return Ok(stream); }
            if result != WAIT_OBJECT_0 || !reader.drain(|action, name| {
                stream.event(pid, limit, action, name, || capture(dir, name, &process))
            })? { return Err(invalid()); }
        }
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use crate::voices::voxcpm_adapter::{Profile, VOXR};
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::time::Duration;

    // Exercise actual Win32 notifications with another process, including
    // replacement of the previous best. No production command reads this variable.
    #[test]
    fn emitting_child() {
        let Some(root) = std::env::var_os("SPEECH_TEST_VOXR_WRITER") else { return; };
        let root = Path::new(&root);
        let pid = std::process::id() + u32::from(std::env::var_os("SPEECH_TEST_OTHER_WRITER").is_some());
        for (serial, (name, bytes)) in [
            ("adapter.epoch1.safetensors", "one"),
            ("adapter.safetensors", "one"),
            ("adapter.epoch2.safetensors", "two"),
            ("adapter.safetensors", "two"),
        ].into_iter().enumerate() {
            let tmp = root.join(format!(".{name}.tmp-{pid}-{serial}"));
            fs::write(&tmp, bytes).unwrap();
            fs::rename(&tmp, root.join(name)).unwrap();
            std::thread::sleep(Duration::from_millis(60));
        }
        std::thread::sleep(Duration::from_millis(400));
    }

    fn hash(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn run() -> RunContext {
        RunContext {
            profile: Profile { profile_id: "test".into(), train_gguf_sha256: "1".repeat(64),
                voxr_revision: VOXR.into(), voxr_version: "test".into(), voxr_archive_sha256: "2".repeat(64) },
            run_id: "run".into(), attempt: 1, dataset_id: "data".into(), revision: 2,
            dataset_sha256: "3".repeat(64), device_id: "cpu".into(), rank: 8, alpha: 16.0, lr: 0.001,
            epochs: 2, seed: 5, max_patches: 100, activation_checkpointing: true,
            warm_start_adapter_id: None, eval_rows: 1,
        }
    }

    #[test]
    fn provenance_precedes_validation_and_cannot_be_minted_from_a_post_exit_file() {
        let nonce = [2; 16];
        for foreign in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let mut producer = Producer::new([4; 32], &run(), nonce);
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", concat!(module_path!(), "::emitting_child").split_once("::").unwrap().1])
                .env("SPEECH_TEST_VOXR_WRITER", tmp.path()).env_remove("SPEECH_TEST_OTHER_WRITER");
            if foreign { cmd.env("SPEECH_TEST_OTHER_WRITER", "1"); }
            let status = producer.spawn(tmp.path(), cmd).unwrap().wait().unwrap();
            assert!(status.success());
            assert_eq!(fs::read(tmp.path().join("adapter.safetensors")).unwrap(), b"two");
            fs::write(tmp.path().join("adapter.safetensors"), b"fake").unwrap();
            if foreign {
                assert!(producer.finish(None).is_err());
                continue;
            }
            let expected = Provenance {
                run: run(), best_epoch: Some(2),
                epoch_sha256: vec![hash(b"one"), hash(b"two")],
                primary_sha256: hash(b"two"),
            };
            let mut mac = blake3::Hasher::new_keyed(&[4; 32]);
            mac.update(b"speech/voxcpm2/producer/v1\0");
            mac.update(&nonce);
            mac.update(&serde_json::to_vec(&expected).unwrap());
            assert_eq!(producer.finish(None).unwrap(), *mac.finalize().as_bytes());
        }
        assert!(Producer::new([4; 32], &run(), nonce).finish(Some(1)).is_err());
    }
}
