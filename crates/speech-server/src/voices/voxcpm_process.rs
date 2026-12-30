mod metrics;
mod producer;
pub(crate) use producer::Producer;

#[cfg(test)]
mod tests;

use super::voxcpm_profile::{DeviceRow, Reason, Release, Selection, Snapshot};
use super::voxcpm_train::{plan, Device, Event, Operation, Plan, Stream, Tool};
use crate::jobs;
use dub_core::proc;
pub(crate) use metrics::{Measurements, Peak, Scope, Unavailable};
use speech_sys::hw::cards;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Profile(Reason),
    Plan,
    ParentGuardUnavailable,
    Attempt(io::ErrorKind),
    Spawn(io::ErrorKind),
    Pipe(io::ErrorKind),
    Wait(io::ErrorKind),
    Cleanup,
    InvalidUtf8,
    Metric,
    NonFiniteLoss,
    Incomplete,
    AdapterLoad,
    OutOfMemory,
    Component,
    Cuda,
    Exited(Option<i32>),
    Cancelled,
    Output,
    Validation,
    Event,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Artifact {
    Epoch(u32),
    Primary,
    Wav,
}

pub(crate) struct Runner {
    selection: Selection,
    gpu: Option<(cards::CardId, cards::ChildMask)>,
}

impl Runner {
    pub(crate) fn select(snapshot: &Snapshot, row: &DeviceRow, tool: Tool) -> Result<Self> {
        let selection = snapshot.select(row, tool).map_err(Error::Profile)?;
        let gpu = match row.card_id() {
            Some(id) => Some((id.clone(), cards::child_mask(id).map_err(gpu_error)?)),
            None => None,
        };
        Ok(Self { selection, gpu })
    }

    /// On the blocking job thread. The output directory must be new. Validation reads
    /// staged files only; the caller owns FORMAT/WAV verification and the later commit.
    pub(crate) fn run(
        &self, repo: &Path, models: &Path, release: Option<&Release>,
        attempt: &Path, operation: Operation<'_>,
        cancelled: impl Fn() -> bool,
        notify: impl FnMut(Event) -> Result<()>,
        validate: impl FnMut(Artifact, &mut File) -> Result<()>,
    ) -> Result<Measurements> {
        self.run_observed(repo, models, release, attempt, operation, None, cancelled, notify, validate)
    }

    pub(crate) fn run_observed(
        &self, repo: &Path, models: &Path, release: Option<&Release>,
        attempt: &Path, operation: Operation<'_>, producer: Option<&mut Producer>,
        cancelled: impl Fn() -> bool,
        notify: impl FnMut(Event) -> Result<()>,
        validate: impl FnMut(Artifact, &mut File) -> Result<()>,
    ) -> Result<Measurements> {
        if matches!(operation, Operation::Train { .. }) != producer.is_some() {
            return Err(Error::Validation);
        }
        let _files = super::voxcpm_profile::render_pass();
        let _pinned = super::voxcpm_profile::applied::hold(repo, models,
            release.ok_or(Error::Profile(Reason::MissingRelease))?).map_err(Error::Profile)?;
        let check = || {
            let resolved = self.selection.recheck(repo, models, release).map_err(Error::Profile)?;
            if matches!(operation, Operation::Train { warm_start: Some(_), .. })
                && !release.is_some_and(|release| release.can_warm_start)
            {
                return Err(Error::Profile(Reason::UnsupportedOperation));
            }
            let plan = plan(resolved.base(), resolved.binary, resolved.device, operation).map_err(|_| Error::Plan)?;
            let mask = self.gpu.as_ref().map(|(_, mask)| mask);
            let command = command(&resolved.program, &plan, resolved.device, mask)?;
            Ok((command, plan, resolved.device))
        };
        let mut system = sysinfo::System::new();
        let card = self.gpu.as_ref().map(|(id, _)| id);
        let sample = |pid| {
            let ram = system.as_mut().map(|system| metrics::ram(system, pid))
                .unwrap_or(Err(Unavailable::ProcessCounter));
            (ram, metrics::vram(card))
        };
        let launch = |command| match producer {
            Some(observer) => observer.spawn(attempt, command),
            None => spawn(command),
        };
        execute(attempt, operation, check, launch, Instant::now, sample, cancelled, notify, validate)
    }
}

fn gpu_error(error: cards::Error) -> Error {
    Error::Profile(Reason::Gpu(error))
}

fn command(program: &Path, plan: &Plan, device: Device, mask: Option<&cards::ChildMask>) -> Result<Command> {
    let executable = match plan.tool {
        Tool::VoxcpmClone => "voxcpm_clone.exe",
        Tool::VoxcpmFinetune => "voxcpm_finetune.exe",
    };
    if !program.is_absolute() || program.file_name() != Some(executable.as_ref()) {
        return Err(Error::Profile(Reason::UnsupportedOperation));
    }
    let directory = program.parent().ok_or(Error::Plan)?;
    let mut command = proc::host_command(program);
    command.env_clear().current_dir(directory).args(&plan.args)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    proc::libraries_beside(&mut command, directory);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let root = std::env::var_os("SystemRoot").ok_or(Error::Component)?;
        command.creation_flags(CREATE_NO_WINDOW)
            .env("SystemRoot", root)
            .env("PATH", std::env::join_paths([directory]).map_err(|_| Error::Plan)?);
    }
    match (device, mask) {
        (Device::Cpu, None) => { command.env("CUDA_VISIBLE_DEVICES", ""); }
        (Device::Cuda, Some(mask)) => {
            command.env("CUDA_DEVICE_ORDER", "PCI_BUS_ID");
            mask.apply_to(&mut command).map_err(gpu_error)?;
        }
        _ => return Err(Error::Profile(Reason::ProfileChanged)),
    }
    Ok(command)
}

fn spawn(mut command: Command) -> Result<Child> {
    #[cfg(windows)]
    if !crate::process_group::bind_children_to_this_process() {
        return Err(Error::ParentGuardUnavailable);
    }
    proc::dies_with_parent(&mut command).spawn().map_err(|e| Error::Spawn(e.kind()))
}

fn check_paths(operation: Operation<'_>, attempt: &Path) -> Result<()> {
    let (out, input, adapter) = match operation {
        Operation::Train { run, out, warm_start, .. } => (Some(out), Some(run.manifest), warm_start),
        Operation::Eval { run, adapter } => (None, Some(run.manifest), adapter),
        Operation::Clone { reference, out, adapter, .. } => (Some(out), reference, adapter),
    };
    if !attempt.is_absolute() || attempt.file_name().is_none()
        || input.is_some_and(|path| !path.is_absolute())
        || adapter.is_some_and(|a| !a.path.is_absolute())
    {
        return Err(Error::Plan);
    }
    if let Some(out) = out {
        let name = out.file_name().and_then(|n| n.to_str()).ok_or(Error::Plan)?;
        if out.parent() != Some(attempt) || name.contains(':') || name.ends_with(['.', ' ']) {
            return Err(Error::Plan);
        }
    }
    Ok(())
}

fn open_staged(path: &Path, directory: bool) -> Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(if directory { FILE_SHARE_READ | FILE_SHARE_WRITE } else { FILE_SHARE_READ });
    }
    let file = options.open(path).map_err(|_| Error::Output)?;
    let meta = file.metadata().map_err(|_| Error::Output)?;
    if (directory && !meta.is_dir()) || (!directory && (!meta.is_file() || meta.len() == 0)) {
        return Err(Error::Output);
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The open handle pins the directory against renames and each output against writes during validation.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || (!directory && info.nNumberOfLinks != 1)
        {
            return Err(Error::Output);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if path.symlink_metadata().map_err(|_| Error::Output)?.is_symlink() || (!directory && meta.nlink() != 1) {
            return Err(Error::Output);
        }
    }
    Ok(file)
}

fn execute<C: ChildControl>(
    attempt: &Path, operation: Operation<'_>,
    mut recheck: impl FnMut() -> Result<(Command, Plan, Device)>,
    spawn_child: impl FnOnce(Command) -> Result<C>,
    now: impl Fn() -> Instant,
    mut sample: impl FnMut(u32) -> (metrics::Sample, metrics::Sample),
    cancelled: impl Fn() -> bool,
    mut notify: impl FnMut(Event) -> Result<()>,
    mut validate: impl FnMut(Artifact, &mut File) -> Result<()>,
) -> Result<Measurements> {
    let check_cancel = || {
        if jobs::cancelled() || cancelled() { Err(Error::Cancelled) } else { Ok(()) }
    };
    let result = (|| {
        check_cancel()?;
        check_paths(operation, attempt)?;
        let (command, plan, backend) = recheck()?;
        check_cancel()?;
        fs::create_dir(attempt).map_err(|e| Error::Attempt(e.kind()))?;
        let _directory = open_staged(attempt, true)?;
        check_cancel()?;
        let started = now();
        let mut session = Session::new(spawn_child(command)?);
        let mut progress = metrics::Progress::default();
        let mut measurements = Measurements::new(backend);
        let mut lines = [metrics::Lines::default(), metrics::Lines::default()];
        let mut last_sample = None;
        let outcome = (|| {
            check_cancel()?;
            let packets = session.readers()?;
            let mut drained = false;
            let mut exit = None;
            while !drained || exit.is_none() {
                check_cancel()?;
                if exit.is_none() {
                    if let Some(status) = session.child.poll().map_err(|e| Error::Wait(e.kind()))? {
                        measurements.elapsed = now().duration_since(started);
                        session.guard.take();
                        exit = Some(status);
                    } else if last_sample.is_none_or(|time| now().duration_since(time) >= Duration::from_millis(250)) {
                        let (ram, vram) = sample(session.child.pid());
                        measurements.observe(ram, vram);
                        last_sample = Some(now());
                    }
                }
                if drained {
                    if exit.is_none() {
                        std::thread::sleep(POLL);
                    }
                    continue;
                }
                match packets.recv_timeout(POLL) {
                    Ok(packet) => {
                        let (stream, bytes) = packet?;
                        let index = usize::from(matches!(stream, Stream::Stderr));
                        let accept = |line: &str| {
                            check_cancel()?;
                            progress.accept(&plan, operation, stream, line, &mut notify)
                        };
                        lines[index].push(&bytes, accept)?;
                    }
                    Err(RecvTimeoutError::Timeout) => (),
                    Err(RecvTimeoutError::Disconnected) => drained = true,
                }
            }
            for (buffer, stream) in lines.iter_mut().zip([Stream::Stdout, Stream::Stderr]) {
                buffer.finish(|line| {
                    check_cancel()?;
                    progress.accept(&plan, operation, stream, line, &mut notify)
                })?;
            }
            exit.ok_or(Error::Cleanup)
        })();
        session.close()?;
        drop(session);
        // A stopped child can leave a complete prefix. Never inspect a
        // primary file here, or accept a warm start without load evidence.
        if let Operation::Train { run, warm_start: None, .. } = operation {
            if check_cancel().is_err() || !matches!(&outcome, Ok(status) if status.success()) {
                let training = plan.training.as_ref().ok_or(Error::Plan)?;
                for epoch in 1..=run.recipe.epochs {
                    let path = training.epoch_path(epoch).map_err(|_| Error::Plan)?;
                    if !path.try_exists().map_err(|_| Error::Output)? {
                        break;
                    }
                    let result = open_staged(&path, false)
                        .and_then(|mut file| validate(Artifact::Epoch(epoch), &mut file));
                    if let Err(reason) = result {
                        tracing::warn!(?reason, epoch, "invalid stopped checkpoint");
                        break;
                    }
                }
            }
        }
        check_cancel()?;
        let status = outcome?;
        if !status.success() {
            let failure = match status.code().map(|code| code as u32) {
                Some(0xc0000135 | 0xc0000139 | 0xc000007b) => Error::Component,
                Some(0xc0000017) => Error::OutOfMemory,
                _ => Error::Exited(status.code()),
            };
            return Err(progress.failure.unwrap_or(failure));
        }
        progress.complete(operation)?;
        let mut verify = |artifact, path: &Path| {
            check_cancel()?;
            let mut file = open_staged(path, false)?;
            validate(artifact, &mut file)?;
            check_cancel()
        };
        match operation {
            Operation::Train { run, out, .. } => {
                let training = plan.training.as_ref().ok_or(Error::Plan)?;
                for epoch in 1..=run.recipe.epochs {
                    verify(Artifact::Epoch(epoch), &training.epoch_path(epoch).map_err(|_| Error::Plan)?)?;
                }
                verify(Artifact::Primary, out)?;
            }
            Operation::Clone { out, .. } => verify(Artifact::Wav, out)?,
            Operation::Eval { .. } => (),
        }
        check_cancel()?;
        recheck()?;
        Ok(measurements)
    })();
    check_cancel()?;
    result
}

const POLL: Duration = Duration::from_millis(40);

#[cfg(test)]
pub(crate) fn simulated_exit(plan: &Plan, op: Operation<'_>, lines: &[(Stream, String)],
    mut notify: impl FnMut(Event) -> Result<()>) -> Result<()> {
    let mut progress = metrics::Progress::default();
    for (stream, line) in lines {
        progress.accept(plan, op, *stream, line, &mut notify)?;
    }
    progress.complete(op)
}
type Pipe = Box<dyn Read + Send>;
type Packet = Result<(Stream, Vec<u8>)>;

trait ChildControl {
    type Guard;
    fn register(&self) -> Self::Guard;
    fn pid(&self) -> u32;
    fn pipes(&mut self) -> Result<[Pipe; 2]>;
    fn poll(&mut self) -> io::Result<Option<ExitStatus>>;
    fn terminate(&mut self) -> io::Result<()>;
    fn reap(&mut self) -> io::Result<ExitStatus>;
}

impl ChildControl for Child {
    type Guard = proc::ChildGuard;

    fn register(&self) -> Self::Guard {
        proc::track(self.id())
    }

    fn pid(&self) -> u32 {
        self.id()
    }

    fn pipes(&mut self) -> Result<[Pipe; 2]> {
        let missing = Error::Pipe(io::ErrorKind::NotConnected);
        Ok([
            Box::new(self.stdout.take().ok_or(missing)?),
            Box::new(self.stderr.take().ok_or(missing)?),
        ])
    }

    fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
        self.try_wait()
    }

    fn terminate(&mut self) -> io::Result<()> {
        self.kill()
    }

    fn reap(&mut self) -> io::Result<ExitStatus> {
        self.wait()
    }
}

struct Session<C: ChildControl> {
    guard: Option<C::Guard>,
    child: C,
    threads: Vec<JoinHandle<()>>,
}

impl<C: ChildControl> Session<C> {
    fn new(child: C) -> Self {
        Self { guard: Some(child.register()), child, threads: Vec::new() }
    }

    fn readers(&mut self) -> Result<Receiver<Packet>> {
        let (sender, receiver) = mpsc::sync_channel(8);
        for (mut pipe, stream) in self.child.pipes()?.into_iter().zip([Stream::Stdout, Stream::Stderr]) {
            let sender = sender.clone();
            self.threads.push(proc::spawn(move || {
                let mut buffer = [0; 8192];
                loop {
                    let packet = match pipe.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(n) => Ok((stream, buffer[..n].to_vec())),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => Err(Error::Pipe(e.kind())),
                    };
                    let failed = packet.is_err();
                    if sender.send(packet).is_err() || failed {
                        break;
                    }
                }
            }));
        }
        Ok(receiver)
    }

    // The receiver goes out of scope first, so even a reader blocked on a full channel can join.
    fn close(&mut self) -> Result<()> {
        let mut failed = false;
        if self.guard.is_some() {
            let killed = self.child.terminate();
            let waited = self.child.reap();
            failed = waited.is_err() || (killed.is_err() && waited.is_ok_and(|s| !s.success()));
            self.guard.take();
        }
        for thread in self.threads.drain(..) {
            failed |= thread.join().is_err();
        }
        if failed { Err(Error::Cleanup) } else { Ok(()) }
    }
}

impl<C: ChildControl> Drop for Session<C> {
    fn drop(&mut self) {
        if self.close().is_err() {
            tracing::error!("VoxCPM child cleanup failed");
        }
    }
}
