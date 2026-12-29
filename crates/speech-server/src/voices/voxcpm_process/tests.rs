use super::*;
use crate::voices::voxcpm_train::{Base, Binary, Factors, Finetune, Recipe, VerifiedAdapter};
use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::path::PathBuf;

const LOAD: &str = r#"LoRA: targets=["q_proj", "v_proj"] rank=16 alpha=32 -> 120 projection(s) adapted, 240 tensor(s) loaded"#;
const UNFROZEN: &str = " (warm start, 120 adapter(s) unfrozen for training)";
const ROW: &str = "epoch 1/1 row 0/1: loss/diff 0.25 loss/stop 0.5 total 0.75";
const EVAL: &str = r#"{"record":"eval","mode":"train","epoch":1,"device":"cpu","weights_dense":false,"eval_rows":1,"eval_seed":3886112493,"max_patches":38,"lambda_diff":1,"lambda_stop":1,"eval_diff":1,"eval_stop":2,"eval_total":3}"#;

struct Fixture {
    _root: tempfile::TempDir,
    attempt: PathBuf,
    out: PathBuf,
    manifest: PathBuf,
    adapter: PathBuf,
    model: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let attempt = root.path().join("попытка 1");
        Self {
            out: attempt.join("result 1.bin"),
            manifest: root.path().join("набор 1.tsv"),
            adapter: root.path().join("private адаптер.bin"),
            model: root.path().join("native model.gguf"),
            attempt,
            _root: root,
        }
    }

    fn adapter(&self) -> VerifiedAdapter<'_> {
        VerifiedAdapter { path: &self.adapter, factors: Recipe::default().factors }
    }

    fn tune(&self) -> Finetune<'_> {
        Finetune {
            manifest: &self.manifest, eval_rows: 1, kept_rows: 2,
            recipe: Recipe { epochs: 1, ..Recipe::default() },
        }
    }

    fn train(&self, warm: bool) -> Operation<'_> {
        Operation::Train {
            run: self.tune(), out: &self.out, activation_checkpointing: true,
            warm_start: warm.then(|| self.adapter()),
        }
    }

    fn clone_op(&self, adapted: bool) -> Operation<'_> {
        Operation::Clone {
            text: "частный текст & --seed 0", seed: 17, reference: None,
            adapter: adapted.then(|| self.adapter()), out: &self.out,
        }
    }

    fn prepare(&self, operation: Operation<'_>) -> Result<(Command, Plan, Device)> {
        let plan = plan(Base::VoxrGgufWithVae(&self.model), Binary::CpuOnly, Device::Cpu, operation).unwrap();
        let program = self._root.path().join("checked kit").join(match plan.tool {
            Tool::VoxcpmClone => "voxcpm_clone.exe",
            Tool::VoxcpmFinetune => "voxcpm_finetune.exe",
        });
        let command = command(&program, &plan, Device::Cpu, None)?;
        Ok((command, plan, Device::Cpu))
    }

    fn simulate(&self, operation: Operation<'_>, child: Fake<'_>) -> Result<Measurements> {
        execute(
            &self.attempt, operation, || self.prepare(operation), |_| Ok(child), Instant::now,
            |_| (Err(Unavailable::ProcessCounter), Err(Unavailable::NotApplicable)),
            || false, |_| Ok(()), |_, _| panic!("invalid output reached verification"),
        )
    }
}

type Log = RefCell<Vec<&'static str>>;

struct Guard<'a>(&'a Log);

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().push("untrack");
    }
}

struct Fake<'a> {
    log: &'a Log,
    pipes: Option<[Pipe; 2]>,
    code: u32,
    running: bool,
}

impl<'a> Fake<'a> {
    fn new(log: &'a Log, stdout: &str, stderr: &str, code: u32) -> Self {
        Self {
            log, code, running: false,
            pipes: Some([Box::new(Cursor::new(stdout.to_owned())), Box::new(Cursor::new(stderr.to_owned()))]),
        }
    }

    fn status(&self) -> ExitStatus {
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        let raw = self.code;
        #[cfg(unix)]
        let raw = (self.code as i32) << 8;
        ExitStatus::from_raw(raw)
    }
}

impl<'a> ChildControl for Fake<'a> {
    type Guard = Guard<'a>;

    fn register(&self) -> Guard<'a> {
        self.log.borrow_mut().push("track");
        Guard(self.log)
    }

    fn pid(&self) -> u32 {
        37
    }

    fn pipes(&mut self) -> Result<[Pipe; 2]> {
        Ok(self.pipes.take().unwrap())
    }

    fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.running {
            Ok(None)
        } else {
            self.reap().map(Some)
        }
    }

    fn terminate(&mut self) -> io::Result<()> {
        self.log.borrow_mut().push("kill");
        self.running = false;
        Ok(())
    }

    fn reap(&mut self) -> io::Result<ExitStatus> {
        self.log.borrow_mut().push("wait");
        Ok(self.status())
    }
}

impl Drop for Fake<'_> {
    fn drop(&mut self) {
        self.log.borrow_mut().push("release");
    }
}

#[test]
fn command_and_binding() {
    let f = Fixture::new();
    let (cmd, plan, _) = f.prepare(f.clone_op(true)).unwrap();
    assert_eq!(cmd.get_current_dir(), Path::new(cmd.get_program()).parent());
    assert_eq!(cmd.get_args().collect::<Vec<_>>(), plan.args);
    assert_eq!(cmd.get_args().nth(5).unwrap(), "частный текст & --seed 0");
    assert!(cmd.get_envs().any(|(key, value)| key == "CUDA_VISIBLE_DEVICES" && value == Some("".as_ref())));
    #[cfg(windows)]
    assert!(cmd.get_envs().any(|(key, value)| key == "PATH" && value == cmd.get_current_dir().map(Path::as_os_str)));
    assert!(command(Path::new("voxcpm_clone.exe"), &plan, Device::Cpu, None).is_err());
    assert!(command(&f.model, &plan, Device::Cpu, None).is_err());
    assert!(command(Path::new(cmd.get_program()), &plan, Device::Cuda, None).is_err());
}

#[test]
fn warm_train_pipes() {
    let f = Fixture::new();
    let operation = f.train(true);
    let log = Log::default();
    let err = format!("{}\n{LOAD} from {}{UNFROZEN}\r\n{ROW}", "я".repeat(500_000), f.adapter.display());
    let start = Instant::now();
    let elapsed = Cell::new(Duration::ZERO);
    let mut events = Vec::new();
    let mut verified = Vec::new();
    let report = execute(
        &f.attempt, operation,
        || {
            log.borrow_mut().push("recheck");
            f.prepare(operation)
        },
        |command| {
            assert_eq!(command.get_args().last().unwrap(), "--checkpoint");
            fs::write(&f.out, b"primary").unwrap();
            fs::write(f.attempt.join("result 1.epoch1.bin"), b"epoch").unwrap();
            elapsed.set(Duration::from_millis(457));
            Ok(Fake::new(&log, EVAL, &err, 0))
        },
        || start + elapsed.get(), |_| panic!("sampling a reaped process"), || false,
        |event| { events.push(event); Ok(()) },
        |artifact, file| {
            assert_eq!(log.borrow().last(), Some(&"release"));
            let mut bytes = String::new();
            file.read_to_string(&mut bytes).unwrap();
            verified.push((artifact, bytes));
            Ok(())
        },
    ).unwrap();
    assert_eq!(report.elapsed, Duration::from_millis(457));
    assert_eq!(report.ram, Err(Unavailable::NoSample));
    assert_eq!(report.vram, Err(Unavailable::NotApplicable));
    assert_eq!(events.len(), 2);
    assert!(events.iter().any(|event| matches!(event, Event::Eval(m) if m.eval_total == 3.0)));
    assert!(events.iter().any(|event| matches!(event, Event::RowProcessed { row_index: 0, .. })));
    assert_eq!(verified, [(Artifact::Epoch(1), "epoch".into()), (Artifact::Primary, "primary".into())]);
    assert_eq!(*log.borrow(), ["recheck", "track", "wait", "untrack", "release", "recheck"]);
}

#[test]
fn utf8_and_eof() {
    let mut lines = metrics::Lines::default();
    let mut result = Vec::new();
    let mut collect = |line: &str| { result.push(line.to_owned()); Ok(()) };
    for byte in "Привет 漢字\r\n".as_bytes() {
        lines.push(&[*byte], &mut collect).unwrap();
    }
    lines.push("два\nтри\nхвост".as_bytes(), &mut collect).unwrap();
    lines.finish(collect).unwrap();
    assert_eq!(result, ["Привет 漢字", "два", "три", "хвост"]);
    lines.push(&[0xd0], |_| panic!()).unwrap();
    assert_eq!(lines.finish(|_| panic!()), Err(Error::InvalidUtf8));
}

#[test]
fn spawn_and_snapshot() {
    for reason in [Error::Cancelled, Error::Profile(Reason::ProfileChanged), Error::Spawn(io::ErrorKind::PermissionDenied)] {
        let f = Fixture::new();
        let operation = f.clone_op(false);
        let result = execute(
            &f.attempt, operation,
            || {
                assert_ne!(reason, Error::Cancelled);
                if matches!(reason, Error::Profile(_)) { Err(reason) } else { f.prepare(operation) }
            },
            |_| -> Result<Fake<'_>> {
                assert!(matches!(reason, Error::Spawn(_)));
                Err(reason)
            },
            Instant::now, |_| panic!(), || reason == Error::Cancelled, |_| panic!(), |_, _| panic!(),
        );
        assert_eq!(result.unwrap_err(), reason);
        assert_eq!(f.attempt.exists(), matches!(reason, Error::Spawn(_)));
    }
}

#[test]
fn cancellation_races() {
    for during_registration in [true, false] {
        let f = Fixture::new();
        let log = Log::default();
        let op = f.clone_op(false);
        let result = execute(
            &f.attempt, op, || f.prepare(op), |_| Ok(Fake::new(&log, "", "CUDA out of memory", 1)),
            Instant::now, |_| panic!(),
            || log.borrow().contains(if during_registration { &"track" } else { &"wait" }),
            |_| panic!(), |_, _| panic!(),
        );
        assert_eq!(result.unwrap_err(), Error::Cancelled);
        let log = log.into_inner();
        assert_eq!(log.contains(&"kill"), during_registration);
        assert_eq!(&log[log.len() - 3..], ["wait", "untrack", "release"]);
    }
}

#[test]
fn pipe_failure_reaps() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }
    let f = Fixture::new();
    let log = Log::default();
    let mut child = Fake::new(&log, "", &"flood\n".repeat(50_000), 1);
    child.pipes.as_mut().unwrap()[0] = Box::new(Broken);
    child.running = true;
    let result = f.simulate(f.train(false), child);
    assert_eq!(result.unwrap_err(), Error::Pipe(io::ErrorKind::BrokenPipe));
    assert_eq!(*log.borrow(), ["track", "kill", "wait", "untrack", "release"]);
}

#[test]
fn stop_during_progress() {
    for cancel in [true, false] {
        let f = Fixture::new();
        let op = f.train(false);
        let log = Log::default();
        let stopping = Cell::new(false);
        let mut child = Fake::new(&log, "", &format!("{ROW}\n{}", "private\n".repeat(50_000)), 1);
        child.running = true;
        let result = execute(
            &f.attempt, op, || f.prepare(op), |_| Ok(child), Instant::now,
            |pid| {
                assert_eq!(pid, 37);
                (Ok(123), Err(Unavailable::NotApplicable))
            },
            || stopping.get(),
            |_| {
                if !cancel {
                    return Err(Error::Event);
                }
                stopping.set(true);
                Ok(())
            },
            |_, _| panic!(),
        );
        assert_eq!(result.unwrap_err(), if cancel { Error::Cancelled } else { Error::Event });
        assert_eq!(*log.borrow(), ["track", "kill", "wait", "untrack", "release"]);
    }
}

#[test]
fn exit_reasons() {
    for (message, reason) in [
        ("CUDA_ERROR_OUT_OF_MEMORY", Error::OutOfMemory),
        ("CUDA driver insufficient", Error::Cuda),
        ("missing component", Error::Component),
        ("private path", Error::Exited(Some(7))),
    ] {
        let f = Fixture::new();
        let log = Log::default();
        let result = f.simulate(f.train(false), Fake::new(&log, "", message, 7));
        assert_eq!(result.unwrap_err(), reason);
    }
}

#[test]
fn metrics_required() {
    for (stdout, stderr, expected) in [
        (EVAL, ROW.replace("0.25", "NaN"), Error::NonFiniteLoss),
        ("{", ROW.into(), Error::Metric),
        ("", ROW.into(), Error::Incomplete),
        (EVAL, String::new(), Error::Incomplete),
        (EVAL, format!("{ROW}\n{ROW}"), Error::Metric),
        (EVAL, ROW.into(), Error::Output),
    ] {
        let f = Fixture::new();
        let log = Log::default();
        let result = f.simulate(f.train(false), Fake::new(&log, stdout, &stderr, 0));
        assert_eq!(result.unwrap_err(), expected);
    }
}

#[test]
fn fresh_outputs() {
    for stale in [false, true] {
        let f = Fixture::new();
        let log = Log::default();
        let op = f.clone_op(false);
        if stale {
            fs::create_dir(&f.attempt).unwrap();
            fs::write(&f.out, b"previous").unwrap();
        }
        let result = execute(
            &f.attempt, op, || f.prepare(op),
            |_| {
                assert!(!stale);
                fs::write(&f.out, b"").unwrap();
                Ok(Fake::new(&log, "", "", 0))
            },
            Instant::now, |_| panic!(), || false, |_| panic!(), |_, _| panic!(),
        );
        assert_eq!(result.unwrap_err(), if stale { Error::Attempt(io::ErrorKind::AlreadyExists) } else { Error::Output });
    }
}

#[test]
fn before_commit() {
    for changed in [false, true] {
        let f = Fixture::new();
        let log = Log::default();
        let op = f.clone_op(true);
        let verified = Cell::new(false);
        let result = execute(
            &f.attempt, op,
            || {
                if verified.get() { Err(Error::Profile(Reason::ProfileChanged)) } else { f.prepare(op) }
            },
            |_| {
                fs::write(&f.out, b"invalid").unwrap();
                Ok(Fake::new(&log, "", LOAD, 0))
            },
            Instant::now, |_| panic!(), || false, |_| panic!(),
            |kind, _| {
                assert_eq!(kind, Artifact::Wav);
                verified.set(true);
                if changed { Ok(()) } else { Err(Error::Validation) }
            },
        );
        assert!(verified.get());
        assert_eq!(result.unwrap_err(), if changed { Error::Profile(Reason::ProfileChanged) } else { Error::Validation });
    }
}

#[test]
fn clone_proof() {
    let f = Fixture::new();
    let op = f.clone_op(true);
    let (_, plan, _) = f.prepare(op).unwrap();
    let confirm = |op, text: &str| {
        let mut progress = metrics::Progress::default();
        for line in text.lines() {
            progress.accept(&plan, op, Stream::Stderr, line, &mut |_| panic!())?;
        }
        progress.complete(op)
    };
    assert_eq!(confirm(op, LOAD), Ok(()));
    assert_eq!(confirm(f.clone_op(false), LOAD), Err(Error::AdapterLoad));
    assert_eq!(confirm(f.clone_op(false), ""), Ok(()));
    for bad in [
        "".into(), "loaded".into(), LOAD.replace("240", "239"), LOAD.replace("120", "119"),
        LOAD.replace("q_proj", "k_proj"), LOAD.replace("rank=16", "rank=8"), LOAD.replace("32", "NaN"),
        format!("{LOAD}\n{LOAD}"), format!("{LOAD} from private-path"), format!("{LOAD}{UNFROZEN}"),
    ] {
        let err = confirm(op, &bad).unwrap_err();
        assert_eq!(err, Error::AdapterLoad);
        assert!(!format!("{err:?}").contains("private"));
    }
    let adapter = VerifiedAdapter { factors: Factors { rank: 8, alpha: 16.0 }, ..f.adapter() };
    let pilot = Operation::Clone { text: "test", reference: None, seed: 0, out: &f.out, adapter: Some(adapter) };
    assert_eq!(confirm(pilot, &LOAD.replace("rank=16 alpha=32", "rank=8 alpha=16")), Ok(()));
    let log = Log::default();
    let missing = f.simulate(op, Fake::new(&log, "", "loading private adapter", 0));
    assert_eq!(missing.unwrap_err(), Error::AdapterLoad);
}

#[test]
fn warm_proof() {
    let f = Fixture::new();
    let warm = f.train(true);
    let (_, plan, _) = f.prepare(warm).unwrap();
    let line = format!("{LOAD} from {}{UNFROZEN}", f.adapter.display());
    let plain = LOAD.split_once(',').unwrap().0;
    let adapted = LOAD.split_once(", 240").unwrap().0;
    let accept = |op, text: &str| {
        metrics::Progress::default().accept(&plan, op, Stream::Stderr, text, &mut |_| panic!())
    };
    assert_eq!(accept(f.train(false), adapted), Ok(()));
    assert_eq!(accept(f.train(false), &line), Err(Error::AdapterLoad));
    for bad in [plain, adapted, LOAD, line.strip_suffix(UNFROZEN).unwrap(), &line.replace("120 adapter", "119 adapter")] {
        assert_eq!(accept(warm, bad), Err(Error::AdapterLoad));
    }
}

#[test]
fn eval_proof() {
    let f = Fixture::new();
    let op = Operation::Eval { run: f.tune(), adapter: Some(f.adapter()) };
    let record = EVAL.replace("train", "eval-only").replace("epoch\":1", "epoch\":null");
    let log = Log::default();
    let err = format!("{LOAD} from {}", f.adapter.display());
    let report = f.simulate(op, Fake::new(&log, &record, &err, 0)).unwrap();
    assert_eq!(report.backend, Device::Cpu);
    let (_, plan, _) = f.prepare(op).unwrap();
    for bad in [LOAD.into(), format!("{err}{UNFROZEN}"), format!("{LOAD} from elsewhere")] {
        let mut progress = metrics::Progress::default();
        assert_eq!(progress.accept(&plan, op, Stream::Stderr, &bad, &mut |_| panic!()), Err(Error::AdapterLoad));
    }
}

#[test]
fn sampled_peaks() {
    let mut report = Measurements::new(Device::Cuda);
    let absent = Err(Unavailable::DeviceCounter(cards::Error::Memory));
    report.observe(Err(Unavailable::ProcessCounter), absent);
    assert_eq!(report.ram, Err(Unavailable::ProcessCounter));
    assert_eq!(report.vram, Err(Unavailable::DeviceCounter(cards::Error::Memory)));
    for (ram, vram) in [(32, 50), (20, 100), (45, 99), (22, 12)] {
        report.observe(Ok(ram), Ok(vram));
    }
    report.observe(Err(Unavailable::ProcessCounter), absent);
    assert_eq!(report.ram.unwrap(), Peak { bytes: 45, scope: Scope::ProcessSample });
    assert_eq!(report.vram.unwrap(), Peak { bytes: 100, scope: Scope::DeviceSample });
}
