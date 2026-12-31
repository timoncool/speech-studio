use super::*;
use crate::app::component_sessions::devices::PhysicalLease;
use process::{Artifact, Error};
use std::{fs::{self, File}, sync::atomic::{AtomicU8, Ordering}};
use train::{Operation, Stream};

const OK: u8 = 0;
const OOM: u8 = 1;
const WAIT: u8 = 2;
const INVALID: u8 = 3;
const BAD_TAG: u8 = 4;
const SHORT_LOAD: u8 = 5;
const BUSY: u8 = 6;
const LATE: u8 = 7;

#[derive(Clone)]
pub(super) struct Simulation {
    pub model: PathBuf,
    mode: Arc<AtomicU8>,
    weights: Arc<Vec<u8>>,
    started: Arc<tokio::sync::Notify>,
}

impl Simulation {
    pub(super) fn acquire(&self) -> Result<Option<schedule::Guard>> {
        if self.mode.load(Ordering::SeqCst) == BUSY {
            let physical = PhysicalLease::fixture(247, true).map_err(|e| e.to_string())?;
            return Ok(Some(schedule::Guard { _physical: physical, _gates: Vec::new() }));
        }
        Ok(None)
    }

    pub(super) fn run(&self, op: Operation<'_>,
        notify: impl FnMut(train::Event) -> std::result::Result<(), Error>,
        mut capture: impl FnMut(Artifact, &mut File) -> std::result::Result<(), Error>,
    ) -> std::result::Result<process::Measurements, Error> {
        let Operation::Train { run, out, warm_start, .. } = op else { panic!() };
        let mode = self.mode.load(Ordering::SeqCst);
        let plan = train::plan(train::Base::VoxrGgufWithVae(&self.model),
            train::Binary::CpuOnly, train::Device::Cpu, op).unwrap();
        let training = plan.training.as_ref().unwrap();
        fs::create_dir(out.parent().unwrap()).unwrap();
        let mut lines = Vec::new();
        if let Some(adapter) = warm_start {
            let n = if mode == SHORT_LOAD { 119 } else { 120 };
            lines.push((Stream::Stderr, format!(
                "LoRA: targets=[\"q_proj\", \"v_proj\"] rank=1 alpha=2 -> 120 projection(s) adapted, 240 tensor(s) loaded from {} (warm start, {n} adapter(s) unfrozen for training)",
                adapter.path.display())));
        }
        for epoch in 1..=2 {
            lines.push((Stream::Stderr, format!("epoch {epoch}/2 row 0/1: loss/diff 1 loss/stop 2 total 3")));
            if run.eval_rows > 0 {
                lines.push((Stream::Stdout, json!({"record":"eval","mode":"train","epoch":epoch,
                    "device":"cpu","weights_dense":false,"eval_rows":1,"eval_seed":3886112493u64,
                    "max_patches":38,"lambda_diff":1,"lambda_stop":1,"eval_diff":1,"eval_stop":2,
                    "eval_total":epoch}).to_string()));
            }
            fs::write(training.epoch_path(epoch).unwrap(), self.weights.as_slice()).unwrap();
        }
        fs::write(out, self.weights.as_slice()).unwrap();
        process::simulated_exit(&plan, op, &lines, notify)?;
        if mode == INVALID {
            fs::write(training.epoch_path(1).unwrap(), b"broken").unwrap();
        }
        for epoch in 1..=2 {
            capture(Artifact::Epoch(epoch), &mut File::open(training.epoch_path(epoch).unwrap()).unwrap())?;
            if mode == OOM {
                return Err(Error::OutOfMemory);
            }
            if mode == WAIT {
                self.started.notify_one();
                while !jobs::cancelled() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                return Err(Error::Cancelled);
            }
        }
        capture(Artifact::Primary, &mut File::open(out).unwrap())?;
        if mode == LATE {
            self.started.notify_one();
            while !jobs::cancelled() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        Ok(process::Measurements { backend: train::Device::Cpu, elapsed: std::time::Duration::from_secs(1),
            ram: Err(process::Unavailable::NoSample), vram: Err(process::Unavailable::NotApplicable) })
    }
}

pub(crate) fn setup(holdout: bool) -> (tempfile::TempDir, Arc<Runs>, Request) {
    use sha2::{Digest, Sha256};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let weights = Arc::new(adapter::Library::test_weights());
    let hash: String = Sha256::digest(weights.as_slice()).iter().map(|b| format!("{b:02x}")).collect();
    let mode = Arc::new(AtomicU8::new(OK));
    let sim = Simulation { model: root.join("model.gguf"), weights, mode: mode.clone(), started: Default::default() };
    let challenge = Challenge::Simulated(Arc::new(move |context, nonce| {
        let run = context.clone();
        let sha = hash.clone();
        let bad = mode.load(Ordering::SeqCst) == BAD_TAG;
        Ok(Box::new(move |prefix| {
            let record = adapter::Provenance {
                best_epoch: (prefix.is_none() && run.eval_rows > 0).then_some(1),
                epoch_sha256: vec![sha.clone(); prefix.unwrap_or(run.epochs) as usize],
                primary_sha256: if prefix.is_some() { String::new() } else { sha }, run,
            };
            let mut mac = blake3::Hasher::new_keyed(&[9; 32]);
            mac.update(b"speech/voxcpm2/producer/v1\0");
            mac.update(&nonce);
            mac.update(&serde_json::to_vec(&record).unwrap());
            Ok(if bad { [0; 32] } else { *mac.finalize().as_bytes() })
        }))
    }));
    let pin = profile::Pin { name: "voxcpm_finetune.exe", size: 1,
        sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" };
    let release = profile::Release { archive: pin, revision: adapter::VOXR, version: "fixture", abi: "fixture",
        programs: [pin, pin], libraries: vec![], notices: vec![], cpu_qualified: true, can_train: true,
        can_compare: false, can_warm_start: true };
    let library = adapter::Library::new(root, [7; 32], [8; 16], [9; 32]);
    let mut runs = Runs::new(root, JobQueue::new(), library, "vox".into(), release, root.into(), root.into(), challenge);
    runs.simulation = Some(sim);
    let mut clips = Vec::new();
    let mut parts = Vec::new();
    for index in 0..=usize::from(holdout) {
        let clip_id = format!("sample{index}");
        clips.push(data::Clip { clip_id: clip_id.clone(), text: "private words".into(), enabled: true,
            split: if index == 0 { data::Split::Train } else { data::Split::Holdout }, ref_clip_id: None });
        let mut samples = vec![0.; 8000];
        samples[800..2000].fill(0.25 + index as f32 * 0.1);
        parts.push((clip_id, crate::audio::wavio::encode_wav(&samples, 16000, 1)));
    }
    let dataset = data::Store::new(root).import(data::Manifest {
        request_id: "data".into(), consent: true, clips,
    }, parts).unwrap();
    let request = Request { request_id: "first".into(), dataset_id: dataset.summary.dataset_id, revision: 1,
        profile_id: "vox".into(), device_id: "cpu".into(), epochs: 2, rank: 1, alpha: 2., lr: 0.0001, seed: 0,
        max_patches: 38, activation_checkpointing: false, warm_start_adapter_id: None };
    (tmp, Arc::new(runs), request)
}

impl Runs {
    pub(crate) fn abandon(&self, request: Request) -> Run {
        let (run, pending) = self.prepare(request).unwrap();
        drop(pending.unwrap());
        run
    }

    pub(crate) fn attach_fixture(self: &Arc<Self>, state: &mut crate::AppState, wait: bool) {
        if wait { self.simulate(WAIT); }
        let library = adapter::Library::new(&state.repo_root, [7; 32], [8; 16], [9; 32]);
        state.bind_voxcpm(library, self.profile.profile_id.clone(), self.release.clone(), self.challenge.clone()).unwrap();
        let service = Arc::get_mut(state.voxcpm.as_mut().unwrap()).unwrap();
        service.simulation = self.simulation.clone();
    }

    pub(crate) fn replace_owner_during_challenge(state: &mut crate::AppState) {
        let service = Arc::get_mut(state.voxcpm.as_mut().unwrap()).unwrap();
        let history = service.history();
        let Challenge::Simulated(challenge) = service.challenge.clone() else { panic!("fixture requires a simulated producer") };
        service.challenge = Challenge::Simulated(Arc::new(move |context, nonce| {
            let evidence = challenge(context, nonce)?;
            let run = history.read(&context.run_id)?.run;
            assert_eq!(run.attempt, context.attempt);
            history.update(&run, |saved| saved.job_id = jobs::new_job_id())?;
            Ok(evidence)
        }));
    }

    fn simulate(&self, mode: u8) {
        self.simulation.as_ref().unwrap().mode.store(mode, Ordering::SeqCst);
    }

    async fn finish(&self, run: &Run, expected: &str) -> Run {
        let snapshot = self.queue.wait(&run.job_id, 10).await.unwrap();
        assert_eq!(snapshot["status"], expected, "{snapshot}");
        assert!(snapshot["pid"].is_null());
        assert!(!snapshot.to_string().contains("private words"));
        assert!(!snapshot.to_string().contains("safetensors"));
        self.read(&run.run_id).unwrap()
    }

    pub(crate) async fn started(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(5),
            self.simulation.as_ref().unwrap().started.notified()).await.unwrap();
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn replay() {
    let (tmp, runs, mut request) = setup(false);
    fs::write(tmp.path().join("job.json"), "foreign").unwrap();
    let (a, b) = tokio::join!(runs.create(request.clone()), runs.create(request.clone()));
    let run = a.unwrap();
    assert_eq!(run.job_id, b.unwrap().job_id);
    request.seed = 3;
    assert_eq!(runs.create(request).await.unwrap_err(), "request_conflict");
    let done = runs.finish(&run, "done").await;
    assert_eq!(done.status, Status::Completed);
    assert_eq!(done.metrics["row"], 1);
    assert!(done.adapter_ids[2].ends_with("-last"));
    runs.queue.remove(&run.job_id).await;
    let reopened = History(runs.history().0);
    reopened.recover().unwrap();
    assert_eq!(reopened.read(&run.run_id).unwrap().run.sequence, done.sequence);
    assert_eq!(fs::read(tmp.path().join("job.json")).unwrap(), b"foreign");
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn warm() {
    let (_tmp, runs, mut request) = setup(true);
    let first = runs.create(request.clone()).await.unwrap();
    let done = runs.finish(&first, "done").await;
    assert!(done.adapter_ids[2].ends_with("-best"));
    let parent = runs.library.open(&done.adapter_ids[2], &runs.profile).unwrap();
    assert_eq!(parent.provenance().1, 1);
    request.warm_start_adapter_id = Some(done.adapter_ids[2].clone());
    request.request_id = "warm".into();
    let next = runs.create(request.clone()).await.unwrap();
    assert_ne!(first.run_id, next.run_id);
    assert!(!runs.finish(&next, "done").await.can_resume);
    runs.simulate(SHORT_LOAD);
    request.request_id = "short".into();
    let bad = runs.create(request.clone()).await.unwrap();
    let failed = runs.finish(&bad, "error").await;
    assert_eq!(failed.reason.as_deref(), Some("adapter_load_failed"));
    assert!(failed.adapter_ids.is_empty());
    request.request_id = "other".into();
    request.rank = 2;
    assert!(runs.create(request).await.is_err());
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn retry() {
    let (_tmp, runs, mut request) = setup(false);
    runs.simulate(OOM);
    let first = runs.create(request.clone()).await.unwrap();
    let failed = runs.finish(&first, "error").await;
    assert_eq!(failed.reason.as_deref(), Some("out_of_memory"));
    assert_eq!(failed.adapter_ids.len(), 1);
    let id = &failed.adapter_ids[0];
    assert!(runs.library.open(id, &runs.profile).is_ok());
    assert!(runs.library.open(&id.replace("-1", "-last"), &runs.profile).is_err());
    runs.simulate(OK);
    request.request_id = "retry".into();
    let next = runs.create(request).await.unwrap();
    assert!(next.attempt > first.attempt);
    runs.history().observe(&first, Some(JobStatus::Cancelled)).unwrap();
    assert_eq!(runs.finish(&next, "done").await.status, Status::Completed);
    assert_eq!(runs.read(&first.run_id).unwrap().status, Status::Failed);
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn stop() {
    let (_tmp, runs, mut request) = setup(false);
    runs.simulate(WAIT);
    let first = runs.create(request.clone()).await.unwrap();
    runs.started().await;
    request.request_id = "queued".into();
    let queued = runs.create(request).await.unwrap();
    assert!(runs.cancel(&first.run_id, first.attempt + 1).await.is_err());
    runs.queue.cancel(&queued.job_id).await.unwrap();
    assert_eq!(runs.read(&queued.run_id).unwrap().status, Status::Cancelled);
    runs.recover().unwrap();
    runs.cancel(&first.run_id, first.attempt).await.unwrap();
    let stopped = runs.finish(&first, "cancelled").await;
    assert_eq!(stopped.status, Status::Cancelled);
    assert_eq!(stopped.adapter_ids.len(), 1);
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn late() {
    let (_tmp, runs, request) = setup(false);
    runs.simulate(LATE);
    let first = runs.create(request).await.unwrap();
    runs.started().await;
    runs.queue.cancel(&first.job_id).await.unwrap();
    let stopped = runs.finish(&first, "cancelled").await;
    assert_eq!(stopped.adapter_ids.len(), 2);
    assert_eq!(stopped.status, Status::Cancelled);
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn reject() {
    let (_tmp, runs, mut request) = setup(false);
    for mode in [INVALID, BAD_TAG] {
        runs.simulate(mode);
        request.request_id = mode.to_string();
        let run = runs.create(request.clone()).await.unwrap();
        assert!(runs.finish(&run, "error").await.adapter_ids.is_empty());
    }
    request.dataset_id = "missing".into();
    request.request_id = "missing".into();
    assert!(runs.create(request).await.is_err());
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn recover() {
    let (_tmp, runs, request) = setup(false);
    let (run, pending) = runs.prepare(request.clone()).unwrap();
    runs.recover().unwrap();
    assert_eq!(runs.read(&run.run_id).unwrap().status, Status::Queued);
    drop(pending);
    runs.recover().unwrap();
    assert_eq!(runs.create(request).await.unwrap().status, Status::Interrupted);
    assert_eq!(runs.list().unwrap().len(), 1);
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn publication() {
    let (_tmp, mut runs, request) = setup(false);
    Arc::get_mut(&mut runs).unwrap().library.fail_publication();
    let run = runs.create(request).await.unwrap();
    let failed = runs.finish(&run, "error").await;
    assert_eq!(failed.reason.as_deref(), Some("publication_failed"));
    assert!(failed.adapter_ids.is_empty());
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn changed_tsv() {
    let (_tmp, runs, request) = setup(false);
    let (_, pending) = runs.prepare(request.clone()).unwrap();
    let (work, _lease) = pending.unwrap();
    let input = runs.input(&request, &work.prepared).unwrap();
    fs::write(input.manifest, "modified").unwrap();
    assert!(runs.input(&request, &work.prepared).is_err());
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn busy() {
    let (_tmp, runs, request) = setup(false);
    runs.simulate(BUSY);
    let same = PhysicalLease::fixture(247, false).unwrap();
    assert_eq!(runs.create(request.clone()).await.unwrap_err(), "busy");
    drop(same);
    let _other = PhysicalLease::fixture(248, false).unwrap();
    let run = runs.create(request).await.unwrap();
    runs.finish(&run, "done").await;
}
