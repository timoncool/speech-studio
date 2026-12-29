use super::{voxcpm_adapter as adapter, voxcpm_data as data, voxcpm_process as process,
    voxcpm_profile as profile, voxcpm_runs::{Runs, Status}, voxcpm_train as train, RenderInput};
use crate::{app::component_sessions::devices::PhysicalLease, components::capabilities::targets::target_id,
    engines::{acpp, hw}, jobs::{self, JobStatus}, AppState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs::{self, File}, io::Read, path::{Path, PathBuf}, sync::{Arc, Mutex}};

#[cfg(test)]
pub(super) mod tests;

type Result<T> = std::result::Result<T, String>;
const SIDES: [&str; 3] = ["a", "b", "a2"];
const IO: &str = "storage_io";
const CHANGED: &str = "snapshot_changed";
const UNAVAILABLE: &str = "profile_unavailable";
const INVALID: &str = "invalid_request";
const WAV: &str = "invalid_wav";
static WRITER: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inputs {
    request_id: String,
    adapter_id: String,
    text: String,
    seed: u64,
    dataset_id: String,
    revision: u64,
    ref_clip_id: Option<String>,
    device_id: String,
    profile_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Request {
    Original(Inputs),
    Repeat { request_id: String, repeat_of: String },
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Measurement {
    pcm_sha256: String,
    wav_sha256: String,
    frames: u32,
    duration_ms: f64,
}

#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    job_id: String,
    key: String,
    payload: String,
    private_sha: String,
    status: Status,
    sides: Vec<Measurement>,
    reason: Option<String>,
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| IO.into())
}

fn root(repo: &Path) -> PathBuf {
    repo.join("training/voxcpm2/comparisons")
}

fn directory(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata().map_err(|_| IO)?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err(CHANGED.into());
    }
    if !meta.is_dir() { return Err(CHANGED.into()); }
    Ok(())
}

fn check_root(repo: &Path) -> Result<()> {
    directory(&repo.join("training"))?;
    directory(&repo.join("training/voxcpm2"))?;
    directory(&root(repo))
}

fn bytes(path: &Path) -> Result<Vec<u8>> {
    if !path.symlink_metadata().map_err(|_| IO)?.is_file() { return Err(CHANGED.into()); }
    let guard = RenderInput::open(path).map_err(|_| IO)?;
    let mut data = Vec::new();
    guard.file().read_to_end(&mut data).map_err(|_| IO)?;
    guard.verify(path).map_err(|_| CHANGED)?;
    Ok(data)
}

fn read(repo: &Path, id: &str) -> Result<Record> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err("not_found".into());
    }
    let dir = root(repo).join(id);
    if !dir.try_exists().map_err(|_| IO)? { return Err("not_found".into()); }
    check_root(repo)?;
    directory(&dir)?;
    // Readers must allow atomic replacement of the state file on Windows.
    let path = dir.join("state.json");
    if !path.symlink_metadata().map_err(|_| IO)?.is_file() { return Err(CHANGED.into()); }
    let record: Record = serde_json::from_slice(&fs::read(path).map_err(|_| IO)?).map_err(|_| IO)?;
    if record.id != id || record.sides.len() > 3 { return Err(CHANGED.into()); }
    Ok(record)
}

fn records(repo: &Path) -> Result<Vec<Record>> {
    if !root(repo).try_exists().map_err(|_| IO)? { return Ok(vec![]); }
    check_root(repo)?;
    let mut records = vec![];
    for entry in fs::read_dir(root(repo)).map_err(|_| IO)? {
        let name = entry.map_err(|_| IO)?.file_name().into_string().map_err(|_| IO)?;
        if !name.starts_with('.') { records.push(read(repo, &name)?); }
    }
    Ok(records)
}

impl Record {
    fn save(&self, repo: &Path) -> Result<()> {
        check_root(repo)?;
        let dir = root(repo).join(&self.id);
        directory(&dir)?;
        crate::platform::fs::write_atomic(&dir.join("state.json"), &encode(self)?).map_err(|_| IO.into())
    }

    fn private(&self, repo: &Path) -> Result<(Inputs, String)> {
        let data = bytes(&root(repo).join(&self.id).join("inputs.json"))?;
        if sha(&data) != self.private_sha { return Err(CHANGED.into()); }
        serde_json::from_slice(&data).map_err(|_| IO.into())
    }

    fn view(&self, repo: &Path) -> Result<Value> {
        let (input, _) = self.private(repo)?;
        let mut value = json!({"comparison_id":self.id,"job_id":self.job_id,"status":self.status,
            "adapter_id":input.adapter_id,"dataset_id":input.dataset_id,"revision":input.revision,
            "profile_id":input.profile_id,"device_id":input.device_id,"seed":input.seed,
            "available_sides":&SIDES[..self.sides.len()],"measurements":self.sides});
        if let Some(id) = input.ref_clip_id { value["ref_clip_id"] = json!(id); }
        if let Some(reason) = &self.reason { value["reason"] = json!(reason); }
        if let [a,b,a2] = self.sides.as_slice() {
            value["base_pcm_equal"] = json!(a.pcm_sha256 == a2.pcm_sha256);
            if b.pcm_sha256 == a.pcm_sha256 || b.pcm_sha256 == a2.pcm_sha256 {
                value["diagnostic"] = json!("adapter_effect_unconfirmed");
            }
        }
        Ok(value)
    }

    fn active(&self) -> bool {
        matches!(self.status, Status::Queued | Status::Running | Status::Cancelling)
    }
}

pub(super) fn recover(repo: &Path) -> Result<()> {
    let _writer = WRITER.lock().map_err(|_| IO)?;
    for mut record in records(repo)? {
        if !record.active() { continue; }
        let lease = File::options().write(true).open(root(repo).join(format!(".{}.lease", record.id))).map_err(|_| IO)?;
        match lease.try_lock() {
            Ok(()) => {
                record.status = Status::Interrupted;
                record.save(repo)?;
            }
            Err(std::fs::TryLockError::WouldBlock) => continue,
            Err(_) => return Err(IO.into()),
        }
    }
    Ok(())
}

pub(super) fn list(repo: &Path) -> Result<Value> {
    let views = records(repo)?.iter().map(|record| record.view(repo)).collect::<Result<Vec<_>>>()?;
    Ok(json!({"comparisons":views}))
}

pub(super) fn get(repo: &Path, id: &str) -> Result<Value> {
    read(repo, id)?.view(repo)
}

pub(super) fn audio(repo: &Path, id: &str, side: &str) -> Result<Vec<u8>> {
    let index = SIDES.iter().position(|&s| s == side).ok_or("not_found")?;
    let record = read(repo, id)?;
    let expected = record.sides.get(index).ok_or("not_found")?;
    let wav = bytes(&root(repo).join(id).join(format!("{side}.wav")))?;
    if sha(&wav) != expected.wav_sha256 { return Err(CHANGED.into()); }
    Ok(wav)
}

fn measure(wav: &[u8]) -> Result<Measurement> {
    decode(wav, |_| {})
}

fn decode(wav: &[u8], mut emit: impl FnMut(f32)) -> Result<Measurement> {
    if wav.len() < 44 || u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize != wav.len()-8 {
        return Err(WAV.into());
    }
    let mut reader = hound::WavReader::new(wav).map_err(|_| WAV)?;
    let spec = reader.spec();
    let frames = reader.duration();
    if spec.sample_rate != 48000 || spec.channels != 1 || frames == 0 { return Err(WAV.into()); }
    let mut hash = Sha256::new();
    let mut audible = false;
    let mut accept = |sample: f32| -> Result<()> {
        if !sample.is_finite() { return Err(WAV.into()); }
        audible |= sample != 0.;
        emit(sample);
        hash.update(sample.to_le_bytes());
        Ok(())
    };
    match spec.sample_format {
        hound::SampleFormat::Float => for sample in reader.samples::<f32>() {
            accept(sample.map_err(|_| WAV)?)?;
        },
        hound::SampleFormat::Int => for sample in reader.samples::<i32>() {
            accept(sample.map_err(|_| WAV)? as f32 / 2f32.powi(i32::from(spec.bits_per_sample)-1))?;
        },
    }
    if !audible { return Err(WAV.into()); }
    Ok(Measurement { frames, duration_ms: f64::from(frames)/48., wav_sha256:sha(wav),
        pcm_sha256:hash.finalize().iter().map(|b| format!("{b:02x}")).collect() })
}

enum Device {
    #[cfg(test)]
    RenderTest(super::voxcpm_apply::tests::Runner),
    Native(process::Runner, profile::Resolved, Option<hw::cards::CardId>),
    #[cfg(test)]
    Fixture(tests::Driver),
}

impl Device {
    fn select(state: &AppState, runs: &Runs, input: &Inputs) -> Result<Self> {
        if !runs.release.can_compare || runs.profile.profile_id != input.profile_id {
            return Err(UNAVAILABLE.into());
        }
        #[cfg(test)]
        if let Some(driver) = &runs.comparison {
            driver.check(input)?;
            return Ok(Self::Fixture(driver.clone()));
        }
        Self::native(&state.repo_root, &state.models_root, runs, &input.device_id)
    }

    fn native(repo: &Path, models: &Path, runs: &Runs, device_id: &str) -> Result<Self> {
        #[cfg(test)]
        if let Some(runner) = super::voxcpm_apply::tests::Runner::current(repo) {
            runner.check(device_id)?;
            return Ok(Self::RenderTest(runner));
        }
        let release = Some(&runs.release);
        let snapshot = profile::snapshot(repo, models, release);
        if !snapshot.can_compare { return Err(UNAVAILABLE.into()); }
        let row = snapshot.devices.iter().find(|row| match row.kind {
            train::Device::Cpu => device_id == "cpu",
            train::Device::Cuda => row.card_id().is_some_and(|id| target_id("cuda", id) == device_id),
        }).ok_or("device_missing")?;
        let runner = process::Runner::select(&snapshot, row, train::Tool::VoxcpmClone).map_err(|_| UNAVAILABLE)?;
        let resolved = snapshot.select(row, train::Tool::VoxcpmClone)
            .and_then(|s| s.recheck(repo, models, release)).map_err(|_| UNAVAILABLE)?;
        Ok(Self::Native(runner, resolved, row.card_id().cloned()))
    }

    fn acquire(&self) -> Result<Option<(PhysicalLease, Vec<std::sync::MutexGuard<'static, ()>>)>> {
        let Self::Native(_, _, Some(card)) = self else { return Ok(None) };
        let inventory = hw::refresh_local_inventory();
        let group = inventory.memory_group(&hw::DeviceKey::Cuda(card.clone())).map_err(|_| "device_missing")?;
        let lease = PhysicalLease::train(group.clone()).map_err(|_| "device_busy")?;
        let gates = acpp::training_gates(&group, &inventory).map_err(|_| "device_busy")?;
        Ok(Some((lease, gates)))
    }

    fn pin(&self, release: &profile::Release) -> Result<Vec<RenderInput>> {
        match self {
            Self::Native(_, resolved, _) => {
                let train::Base::VoxrGgufWithVae(model) = resolved.base() else { return Err(UNAVAILABLE.into()) };
                let dir = resolved.program.parent().ok_or(UNAVAILABLE)?;
                let mut paths = vec![resolved.program.clone(), model.to_owned()];
                paths.extend(release.libraries.iter().map(|pin| dir.join(pin.name)));
                paths.iter().map(|path| RenderInput::open(path).map_err(|_| UNAVAILABLE.into())).collect()
            }
            #[cfg(test)]
            Self::Fixture(driver) => Ok(vec![RenderInput::open(&driver.model).map_err(|_| UNAVAILABLE)?]),
            #[cfg(test)]
            Self::RenderTest(driver) => Ok(vec![RenderInput::open(&driver.model).map_err(|_| UNAVAILABLE)?]),
        }
    }

    fn plan(&self, operation: train::Operation<'_>) -> Result<train::Plan> {
        let (base, binary, device) = match self {
            Self::Native(_, resolved, _) => (resolved.base(), resolved.binary, resolved.device),
            #[cfg(test)]
            Self::Fixture(driver) => (train::Base::VoxrGgufWithVae(&driver.model), train::Binary::CpuOnly, train::Device::Cpu),
            #[cfg(test)]
            Self::RenderTest(driver) => (train::Base::VoxrGgufWithVae(&driver.model), train::Binary::CpuOnly, train::Device::Cpu),
        };
        train::plan(base, binary, device, operation).map_err(|_| "invalid_recipe".into())
    }

    fn run(&self, repo: &Path, models: &Path, runs: &Runs, dir: &Path, operation: train::Operation<'_>) -> Result<Vec<u8>> {
        let mut wav = Vec::new();
        let mut capture = |artifact, file: &mut File| {
            if artifact != process::Artifact::Wav { return Err(process::Error::Output); }
            file.read_to_end(&mut wav).map_err(|_| process::Error::Output)?;
            Ok(())
        };
        let outcome = match self {
            Self::Native(runner, _, _) => runner.run(repo, models, Some(&runs.release),
                dir, operation, jobs::cancelled, |_| Ok(()), &mut capture).map(|_| ()),
            #[cfg(test)]
            Self::Fixture(driver) => driver.run(self.plan(operation)?, operation, &mut capture),
            #[cfg(test)]
            Self::RenderTest(driver) => driver.run(self.plan(operation)?, operation, &mut capture),
        };
        outcome.map_err(|e| match e {
            process::Error::AdapterLoad => "adapter_load_failed",
            process::Error::Cancelled => jobs::CANCELLED,
            process::Error::OutOfMemory => "out_of_memory",
            process::Error::Profile(_) => UNAVAILABLE,
            _ => "clone_failed",
        })?;
        Ok(wav)
    }
}

pub(super) fn check_render(repo: &Path, models: &Path, runs: &Runs, device_id: &str) -> Result<()> {
    Device::native(repo, models, runs, device_id).map(|_| ())
}

pub(super) fn render(
    repo: &Path, models: &Path, runs: &Runs, adapter: &adapter::Snapshot,
    text: &str, seed: u64, reference: &Path,
) -> Result<Vec<f32>> {
    let _installation = crate::app::component_sessions::Sessions::pin_live(repo, models)
        .map_err(|_| UNAVAILABLE)?;
    let device = Device::native(repo, models, runs, &adapter.provenance().0.device_id)?;
    let _lease = device.acquire()?;
    let _kit = device.pin(&runs.release)?;
    let temp = tempfile::tempdir_in(repo).map_err(|_| IO)?;
    let stage = temp.path().join("stage-b");
    let output = stage.join("output.wav");
    let operation = train::Operation::Clone {
        text, seed, reference: Some(reference), out: &output,
        adapter: Some(adapter.verified(1.).map_err(|_| CHANGED)?),
    };
    jobs::check_cancelled()?;
    let wav = device.run(repo, models, runs, &stage, operation)?;
    let mut samples = Vec::new();
    decode(&wav, |sample| samples.push(sample))?;
    Ok(samples)
}

struct Work {
    device: Device,
    input: Inputs,
    prepared: data::Prepared,
    fingerprint: String,
    reference: Option<PathBuf>,
    _reference_guard: Option<RenderInput>,
    _installation: crate::app::component_sessions::JobSnapshot,
    _kit: Vec<RenderInput>,
}

fn version(runs: &Runs, input: &Inputs) -> Result<adapter::Snapshot> {
    let item = runs.adapters()?.into_iter()
        .find(|a| a.adapter_id == input.adapter_id).ok_or("not_found")?;
    if !item.can_compare { return Err(UNAVAILABLE.into()); }
    let snapshot = runs.library.open(&input.adapter_id, &runs.profile).map_err(|_| CHANGED)?;
    let (p, epoch) = snapshot.provenance();
    if p.dataset_id != input.dataset_id || p.revision != input.revision || p.run_id != item.run_id
        || p.rank != item.rank || p.alpha != item.alpha || epoch != item.epoch || p.profile != runs.profile {
        return Err(CHANGED.into());
    }
    snapshot.verified(1.).map_err(|_| CHANGED)?;
    Ok(snapshot)
}

fn verify_data(store: &data::Store, prepared: &data::Prepared, input: &Inputs,
    snapshot: &adapter::Snapshot) -> Result<Option<PathBuf>> {
    let (p, _) = snapshot.provenance();
    let dataset = store.read(&input.dataset_id, None).map_err(|e| e.code)?;
    if !dataset.consent { return Err("consent_required".into()); }
    if dataset.summary.revision != input.revision {
        return Err(format!("revision_conflict:{}", dataset.summary.revision));
    }
    if p.dataset_sha256 != prepared.digest { return Err(CHANGED.into()); }
    let recipe = train::Recipe { factors:snapshot.verified(1.).map_err(|_| CHANGED)?.factors,
        lr:p.lr, epochs:p.epochs, seed:p.seed, max_patches:p.max_patches };
    let run = store.finetune(prepared, recipe).map_err(|e| e.code)?;
    let Some(id) = &input.ref_clip_id else { return Ok(None) };
    // DATA emits enabled rows in split order, retaining the original file index across edits.
    let index = [data::Split::Train, data::Split::Holdout].into_iter()
        .flat_map(|split| dataset.clips.iter().filter(move |c| c.clip.enabled && c.clip.split == split))
        .position(|c| &c.clip.clip_id == id).ok_or("unknown_clip")?;
    let tsv = bytes(run.manifest)?;
    if sha(&tsv) != prepared.manifest_sha { return Err(CHANGED.into()); }
    let name = std::str::from_utf8(&tsv).map_err(|_| CHANGED)?.lines().nth(index+1)
        .and_then(|line| line.split_once('\t')).map(|pair| pair.0).ok_or(CHANGED)?;
    let number = name.strip_suffix(".wav").ok_or(CHANGED)?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) { return Err(CHANGED.into()); }
    Ok(Some(run.manifest.with_file_name(name)))
}

pub(super) fn fingerprint(runs: &Runs, adapter: &adapter::Snapshot, reference: Option<&Path>) -> Result<String> {
    let pins: Vec<_> = runs.release.programs.iter().chain(&runs.release.libraries)
        .map(|pin| (pin.name, pin.size, pin.sha256)).collect();
    let wav = reference.map(bytes).transpose()?.map(|b| sha(&b));
    Ok(sha(&encode(&(adapter.provenance(), runs.release.abi, pins, wav))?))
}

impl Work {
    fn operation<'a>(&'a self, adapter: &'a adapter::Snapshot, side: &str, out: &'a Path) -> Result<train::Operation<'a>> {
        Ok(train::Operation::Clone { text:&self.input.text, seed:self.input.seed, out,
            reference:self.reference.as_deref(),
            adapter:if side == "b" { Some(adapter.verified(1.).map_err(|_| CHANGED)?) } else { None } })
    }

    fn verify(&self, state: &AppState, runs: &Runs) -> Result<adapter::Snapshot> {
        #[cfg(test)]
        if let Device::Fixture(driver) = &self.device { driver.check(&self.input)?; }
        let adapter = version(runs, &self.input)?;
        let path = verify_data(&data::Store::new(&state.repo_root), &self.prepared, &self.input, &adapter)?;
        if let (Some(guard), Some(path)) = (&self._reference_guard, &path) {
            guard.verify(path).map_err(|_| CHANGED)?;
        }
        if path != self.reference || fingerprint(runs, &adapter, path.as_deref())? != self.fingerprint {
            return Err(CHANGED.into());
        }
        Ok(adapter)
    }

    fn execute(self, state: AppState, id: String, progress: jobs::ProgressFn) -> Result<Value> {
        let repo = &state.repo_root;
        let runs = state.voxcpm.as_ref().ok_or(UNAVAILABLE)?;
        let dir = root(repo).join(&id);
        let _guard = self.device.acquire()?;
        let ctl = jobs::current().ok_or("missing_job")?;
        let expected = sha(&encode(&(&self.input, &self.fingerprint))?);
        transition(repo, &id, |record| record.status = Status::Running)?;
        for (index, side) in SIDES.into_iter().enumerate() {
            jobs::check_cancelled()?;
            check_root(repo)?;
            directory(&dir)?;
            if sha(&bytes(&dir.join("inputs.json"))?) != expected { return Err(CHANGED.into()); }
            let adapter = self.verify(&state, runs)?;
            let stage = dir.join(format!("stage-{side}"));
            let output = stage.join("output.wav");
            let op = self.operation(&adapter, side, &output)?;
            progress(json!({"stage":"voxcpm_compare","pct":index*100/3}));
            jobs::check_cancelled()?;
            let wav = self.device.run(repo, &state.models_root, runs, &stage, op)?;
            let measurement = measure(&wav)?;
            self.verify(&state, runs)?;
            jobs::check_cancelled()?;
            let path = dir.join(format!("{side}.wav"));
            directory(&dir)?;
            tempfile_publish(&path, &wav)?;
            if sha(&bytes(&path)?) != measurement.wav_sha256 { return Err(CHANGED.into()); }
            if side == "a2" { ctl.commit_preview(|| {})?; }
            transition(repo, &id, |record| {
                record.sides.push(measurement);
                if side == "a2" { record.status = Status::Completed; }
            })?;
        }
        Ok(json!({"status":"completed"}))
    }
}

fn tempfile_publish(path: &Path, wav: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or(IO)?).map_err(|_| IO)?;
    file.write_all(wav).map_err(|_| IO)?;
    file.as_file().sync_all().map_err(|_| IO)?;
    file.persist_noclobber(path).map_err(|_| "publication_failed")?;
    Ok(())
}

fn transition(repo: &Path, id: &str, update: impl FnOnce(&mut Record)) -> Result<()> {
    let _lock = WRITER.lock().map_err(|_| IO)?;
    let mut record = read(repo, id)?;
    if !record.active() || record.status == Status::Cancelling { return Err(jobs::CANCELLED.into()); }
    update(&mut record);
    record.save(repo)
}

fn observe(repo: &Path, id: &str, status: Option<JobStatus>) -> Result<()> {
    let _lock = WRITER.lock().map_err(|_| IO)?;
    let mut record = read(repo, id)?;
    if !record.active() { return Ok(()); }
    record.status = match status {
        None => Status::Cancelling,
        Some(JobStatus::Cancelled) => Status::Cancelled,
        Some(_) => Status::Failed,
    };
    record.save(repo)
}

fn admit(state: &AppState, request: Request) -> Result<(Record, Option<(Work, File)>)> {
    state.voxcpm_recovery.clone().map_err(|_| IO)?;
    let repo = &state.repo_root;
    let request_id = match &request {
        Request::Original(input) => &input.request_id,
        Request::Repeat { request_id, .. } => request_id,
    };
    if request_id.trim().is_empty() || request_id.len() > 128 { return Err(INVALID.into()); }
    let key = sha(request_id.as_bytes());
    let payload = sha(&encode(&request)?);
    let replay = || -> Result<Option<Record>> {
        let record = records(repo)?.into_iter().find(|r| r.key == key);
        if record.as_ref().is_some_and(|r| r.payload != payload) { return Err("request_conflict".into()); }
        Ok(record)
    };
    if let Some(existing) = replay()? { return Ok((existing, None)); }
    let (input, previous) = match request {
        Request::Original(input) => (input, None),
        Request::Repeat { repeat_of, .. } => {
            let (input, fingerprint) = read(repo, &repeat_of)?.private(repo)?;
            (input, Some(fingerprint))
        }
    };
    if input.seed >= 1 << 53 || input.text.trim().is_empty() || input.text.contains('\0')
        || input.text.encode_utf16().count() > 8192 || input.revision == 0 {
        return Err(INVALID.into());
    }
    let runs = state.voxcpm.as_ref().ok_or(UNAVAILABLE)?;
    let installation = state.sessions.pin().map_err(|_| UNAVAILABLE)?;
    let device = Device::select(state, runs, &input)?;
    let _guard = device.acquire()?;
    let kit = device.pin(&runs.release)?;
    let adapter = version(runs, &input)?;
    let store = data::Store::new(repo);
    let prepared = store.prepare(&input.dataset_id, input.revision, adapter.provenance().0.max_patches)
        .map_err(|e| e.code)?;
    let reference = verify_data(&store, &prepared, &input, &adapter)?;
    let guard = reference.as_deref().map(RenderInput::open).transpose().map_err(|_| CHANGED)?;
    let fingerprint = fingerprint(runs, &adapter, reference.as_deref())?;
    if previous.is_some_and(|p| p != fingerprint) { return Err(CHANGED.into()); }
    let private = encode(&(&input, &fingerprint))?;
    let work = Work { input, device, prepared, fingerprint, reference, _reference_guard:guard,
        _installation:installation, _kit:kit };
    let record = Record { id:uuid::Uuid::new_v4().simple().to_string(), job_id:jobs::new_job_id(),
        key:key.clone(), payload:payload.clone(), private_sha:sha(&private), status:Status::Queued, sides:vec![], reason:None };
    let dir = root(repo).join(&record.id);
    for side in SIDES {
        let output = dir.join(format!("stage-{side}/output.wav"));
        work.device.plan(work.operation(&adapter, side, &output)?)?;
    }
    work.verify(state, runs)?;
    let _lock = WRITER.lock().map_err(|_| IO)?;
    fs::create_dir_all(root(repo)).map_err(|_| IO)?;
    check_root(repo)?;
    let admission = File::options().write(true).create(true).truncate(false).open(root(repo).join(".history")).map_err(|_| IO)?;
    admission.lock().map_err(|_| IO)?;
    if let Some(existing) = replay()? { return Ok((existing, None)); }
    let stage = tempfile::tempdir_in(root(repo)).map_err(|_| IO)?;
    let lease = File::create_new(root(repo).join(format!(".{}.lease", record.id))).map_err(|_| IO)?;
    lease.lock().map_err(|_| IO)?;
    for (name, data) in [("inputs.json", private), ("state.json", encode(&record)?)] {
        crate::platform::fs::write_atomic(&stage.path().join(name), &data).map_err(|_| IO)?;
    }
    fs::rename(stage.path(), dir).map_err(|_| IO)?;
    Ok((record, Some((work, lease))))
}

pub(super) async fn create(state: AppState, request: Request) -> Result<Value> {
    tokio::spawn(async move {
        let owner = state.clone();
        let (record, pending) = tokio::task::spawn_blocking(move || admit(&owner, request)).await.map_err(|_| IO)??;
        let repo = state.repo_root.clone();
        let id = record.id.clone();
        let Some((work, lease)) = pending else { return record.view(&repo) };
        let mut meta = jobs::JobMeta::training(record.job_id, format!("comparison:{id}"), Box::new(move |status| {
            let _lease = &lease;
            if let Err(reason) = observe(&repo, &id, status) {
                tracing::error!(%reason, "comparison persistence failed");
            }
        }));
        meta.kind = jobs::JobKind::VoxcpmCompare;
        let owner = state.clone();
        let id = record.id.clone();
        let job: jobs::JobFn = Box::new(move |progress| {
            let repo = owner.repo_root.clone();
            let result = work.execute(owner, id.clone(), progress);
            if let Err(reason) = &result {
                if jobs::current().ok_or("missing_job")?.commit_preview(|| {}).is_ok() {
                    transition(&repo, &id, |record| {
                        record.reason = Some(reason.clone());
                        record.status = Status::Failed;
                    })?;
                }
            }
            result
        });
        if state.jobs.enqueue(meta, job).await.is_err() {
            observe(&state.repo_root, &record.id, Some(JobStatus::Error))?;
            return Err("enqueue_failed".into());
        }
        get(&state.repo_root, &record.id)
    }).await.map_err(|_| IO)?
}
