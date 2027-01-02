//! Запись голоса с микрофона (нативный cpal + hound → mono 16-bit WAV). Порт Higgs recorder.rs, но
//! уровень отдаём через атомик (GET /record/level опрашивает), не Tauri-события. WAV идёт в референс
//! клонирования / голос в галерею.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

use super::{library, namespace};

struct RecState {
    library: Option<LibraryTake>,
    stop_tx: Sender<()>,
    finalized: std::sync::mpsc::Receiver<Result<(), String>>,
    private: Option<Arc<Mutex<PrivatePcm>>>,
    path: std::path::PathBuf,
    /// A microphone test: a recording that starts takes the microphone from it.
    test: bool,
    since: std::time::Instant,
}

#[derive(Default)]
struct PrivatePcm {
    samples: Vec<f32>,
    failed: bool,
    rate: u32,
}

impl PrivatePcm {
    fn append(&mut self, samples: &[f32], rate: u32, failed: bool) {
        self.failed |= failed || rate == 0 || (self.rate != 0 && self.rate != rate)
            || samples.iter().any(|value| !value.is_finite());
        if self.failed {
            return;
        }
        self.rate = rate;
        self.samples.extend_from_slice(samples);
    }
}

pub(crate) enum Input {
    Device(Option<String>),
    #[cfg(test)]
    Synthetic(Vec<f32>, Vec<f32>, bool),
}

pub(crate) struct SampleCapture {
    pcm: Arc<Mutex<PrivatePcm>>,
    active: bool,
}

impl SampleCapture {
    pub(crate) fn start(input: Input) -> Result<Self, String> {
        let pcm = Arc::new(Mutex::new(PrivatePcm::default()));
        begin(None, input, false, Some(pcm.clone()), None)?;
        Ok(Self { pcm, active: true })
    }

    pub(crate) fn cancel(mut self) -> Result<(), String> {
        self.active = false;
        stop_matching(None, Some(&self.pcm)).map(drop)
    }

    pub(crate) fn finish(mut self) -> Result<(Vec<f32>, u32), String> {
        self.active = false;
        stop_matching(None, Some(&self.pcm))?;
        let mut pcm = self.pcm.lock().map_err(|_| "pcm poisoned")?;
        if pcm.samples.is_empty() || pcm.rate == 0 || pcm.samples.len() > u32::MAX as usize {
            return Err("invalid capture length".into());
        }
        Ok((std::mem::take(&mut pcm.samples), pcm.rate))
    }
}

impl Drop for SampleCapture {
    fn drop(&mut self) {
        if self.active && stop_matching(None, Some(&self.pcm)).is_err() {
            tracing::warn!("private capture stop failed");
        }
        let mut pcm = self.pcm.lock().unwrap_or_else(|p| p.into_inner());
        pcm.samples.fill(0.0);
        pcm.samples.clear();
        pcm.failed = true;
    }
}

pub(crate) struct Dictation {
    _dir: tempfile::TempDir,
    pcm: Arc<Mutex<PrivatePcm>>,
    active: bool,
}

impl Dictation {
    pub(crate) fn start(device: Option<String>) -> Result<Self, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let pcm = Arc::new(Mutex::new(PrivatePcm::default()));
        begin(Some(&dir.path().join("input.wav")), Input::Device(device), false, Some(pcm.clone()), None)?;
        Ok(Self { _dir: dir, pcm, active: true })
    }

    #[cfg(test)]
    pub(crate) fn synthetic(first: Vec<f32>, tail: Vec<f32>, delay: std::time::Duration) -> Result<Self, String> {
        let mut guard = recorder().lock().unwrap();
        if guard.busy || guard.running.is_some() {
            return Err(t!("record-busy"));
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.wav");
        let spec = hound::WavSpec { channels: 1, sample_rate: 16000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for sample in &first {
            writer.write_sample((sample * i16::MAX as f32) as i16).unwrap();
        }
        let pcm = Arc::new(Mutex::new(PrivatePcm { samples: first, failed: false, rate: 16000 }));
        let (stop_tx, stop) = std::sync::mpsc::channel();
        let (done, finalized) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            stop.recv().unwrap();
            std::thread::sleep(delay);
            for sample in tail {
                writer.write_sample((sample * i16::MAX as f32) as i16).unwrap();
            }
            done.send(writer.finalize().map_err(|e| e.to_string())).unwrap();
        });
        rate_cell().store(16000, Ordering::Relaxed);
        guard.running = Some(RecState {
            stop_tx, finalized, path, private: Some(pcm.clone()), library: None, test: false, since: std::time::Instant::now(),
        });
        Ok(Self { _dir: dir, pcm, active: true })
    }

    /// Only the owner of this private capture may open its level stream. The reader
    /// never keeps recording alive, copies samples, or publishes them to /record/level.
    pub(crate) fn level_reader(&self) -> impl FnMut() -> Option<u8> + Send + 'static {
        let weak = Arc::downgrade(&self.pcm);
        let mut seen = 0;
        move || {
            let source = weak.upgrade()?;
            let Ok(pcm) = source.try_lock() else { return Some(0) };
            if pcm.failed {
                return None;
            }
            // At most the newest 80 ms, even after a suspended or slow webview.
            let end = pcm.samples.len();
            let start = seen.max(end.saturating_sub(pcm.rate as usize * 80 / 1000));
            seen = end;
            let frame = pcm.samples.get(start..end)?;
            if frame.is_empty() {
                return Some(0);
            }
            let power = frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32;
            // One byte of loudness, not PCM. Silence below -60 dBFS, full at -12 dBFS.
            let normalized = (10.0 * power.max(1e-6).log10() + 60.0) / 48.0;
            Some((normalized.clamp(0.0, 1.0) * 255.0).round() as u8)
        }
    }

    pub(crate) fn draft(&self) -> Result<(Vec<f32>, u32), String> {
        let guard = recorder().lock().map_err(|_| "recorder poisoned")?;
        if !guard.running.as_ref().and_then(|r| r.private.as_ref()).is_some_and(|p| Arc::ptr_eq(p, &self.pcm)) {
            return Err(t!("record-test-other"));
        }
        let pcm = self.pcm.lock().map_err(|_| "pcm poisoned")?;
        if pcm.failed {
            return Err("capture failed".into());
        }
        Ok((pcm.samples.clone(), rate()))
    }

    pub(crate) fn stop(&mut self) -> Result<PathBuf, String> {
        self.active = false;
        stop_matching(None, Some(&self.pcm))
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        if self.active && self.stop().is_err() {
            tracing::warn!("dictation stop failed");
        }
    }
}

#[derive(Default)]
struct Slot {
    running: Option<RecState>,
    busy: bool,
}

// Reserve the device across open/close without holding the recorder mutex during I/O.
struct Transition<'a>(&'a Mutex<Slot>);

impl Drop for Transition<'_> {
    fn drop(&mut self) {
        self.0.lock().expect("recorder").busy = false;
    }
}

fn recorder() -> &'static Mutex<Slot> {
    static R: OnceLock<Mutex<Slot>> = OnceLock::new();
    R.get_or_init(Mutex::default)
}

/// Where the microphone's sound also goes while it records, mono at `rate()`: live recognition listens there.
fn tap_cell() -> &'static Mutex<Option<Sender<Vec<f32>>>> {
    static T: OnceLock<Mutex<Option<Sender<Vec<f32>>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

fn rate_cell() -> &'static AtomicU32 {
    static R: OnceLock<AtomicU32> = OnceLock::new();
    R.get_or_init(|| AtomicU32::new(0))
}

/// Sends the recording's sound to `to` as it comes, or stops sending it.
pub fn tap(to: Option<Sender<Vec<f32>>>) {
    *tap_cell().lock().unwrap_or_else(|p| p.into_inner()) = to;
}

/// The sample rate the microphone records at, while it records.
pub fn rate() -> u32 {
    rate_cell().load(Ordering::Relaxed)
}

fn peak_cell() -> &'static AtomicU32 {
    static P: OnceLock<AtomicU32> = OnceLock::new();
    P.get_or_init(|| AtomicU32::new(0))
}

/// Текущий пик 0..1 (для метра уровня).
pub fn level() -> f32 {
    f32::from_bits(peak_cell().load(Ordering::Relaxed))
}

/// Имя микрофона для UI и выбора: FriendlyName устройства (WASAPI).
fn device_name(d: &cpal::Device) -> Option<String> {
    use cpal::traits::DeviceTrait;
    d.description().ok().map(|desc| desc.name().to_string())
}

/// Список микрофонов (первым — системный по умолчанию).
pub fn input_devices() -> Vec<String> {
    use cpal::traits::HostTrait;
    let host = cpal::default_host();
    let def = host.default_input_device().and_then(|d| device_name(&d));
    let mut names = Vec::new();
    if let Some(n) = &def {
        names.push(n.clone());
    }
    if let Ok(devs) = host.input_devices() {
        for d in devs {
            if let Some(n) = device_name(&d) {
                if Some(&n) != def.as_ref() {
                    names.push(n);
                }
            }
        }
    }
    names
}

/// Начать запись в WAV по пути `path`. `device` — имя микрофона (None = системный).
pub fn start(path: &std::path::Path, device: Option<String>) -> Result<(), String> {
    begin(Some(path), Input::Device(device), false, None, None)
}

/// A microphone test (`start` for a recording that gives way): it holds the microphone until a real recording starts.
pub fn start_test(path: &std::path::Path, device: Option<String>) -> Result<(), String> {
    begin(Some(path), Input::Device(device), true, None, None)
}

pub(crate) struct LibraryTake {
    stage: tempfile::TempDir,
    actor: String,
    id: uuid::Uuid,
    pub(crate) name: String,
}

impl LibraryTake {
    pub(crate) fn new(dir: &Path, name: String, actor: String) -> Result<Self, String> {
        if library::check_name(&name)? != name {
            return Err(t!("voices-bad-name"));
        }
        let work = dir.join(library::WORK);
        std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let stage = tempfile::tempdir_in(work).map_err(|e| e.to_string())?;
        Ok(Self { stage, actor, name, id: uuid::Uuid::new_v4() })
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.stage.path().join("input.wav")
    }

    fn matches(&self, dir: &Path, actor: &str, id: Option<&str>) -> bool {
        self.stage.path().parent().is_some_and(|parent| parent == dir.join(library::WORK))
            && self.actor == actor && id.is_none_or(|id| id == self.id.to_string())
    }

    pub(crate) fn save(&self, dir: &Path) -> Result<Option<String>, String> {
        let bytes = std::fs::read(self.path()).map_err(|e| e.to_string())?;
        let mut reader = hound::WavReader::new(bytes.as_slice()).map_err(|e| e.to_string())?;
        let spec = reader.spec();
        if spec.channels != 1 || spec.sample_rate == 0 || spec.bits_per_sample != 16
            || spec.sample_format != hound::SampleFormat::Int || reader.len() == 0
            || bytes.len() as u64 != 44 + u64::from(reader.len()) * 2
            || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize != bytes.len() - 8
        {
            return Err(t!("voice-bad-audio", name = self.name.clone()));
        }
        if sample_peak(&mut reader)? < SILENT_PEAK {
            return Ok(None);
        }
        library::save_microphone(dir, &self.name, &bytes, library::write_card).map(Some)
    }
}

pub(crate) fn start_library(dir: &Path, name: String, actor: String, device: Option<String>) -> Result<String, String> {
    let take = LibraryTake::new(dir, name, actor)?;
    let id = take.id.to_string();
    begin(Some(&take.path()), Input::Device(device), false, None, Some(take))?;
    Ok(id)
}

pub(crate) fn library_session(dir: &Path, actor: &str, id: Option<&str>) -> Result<String, String> {
    let guard = recorder().try_lock().map_err(|_| t!("record-busy"))?;
    let running = guard.running.as_ref().ok_or_else(|| t!("record-not-recording"))?;
    running.library.as_ref().filter(|take| take.matches(dir, actor, id))
        .map(|take| take.id.to_string()).ok_or_else(|| t!("record-test-other"))
}

pub(crate) fn stop_library(dir: &Path, actor: &str, id: &str) -> Result<LibraryTake, String> {
    finish_session(recorder(), dir, actor, id)
}

fn finish_session(slot: &Mutex<Slot>, dir: &Path, actor: &str, id: &str) -> Result<LibraryTake, String> {
    let mut guard = slot.lock().map_err(|_| "recorder poisoned")?;
    let running = guard.running.as_mut().ok_or_else(|| t!("record-not-recording"))?;
    let take = running.library.take_if(|take| take.matches(dir, actor, Some(id)))
        .ok_or_else(|| t!("record-test-other"))?;
    let state = guard.running.take().unwrap();
    guard.busy = true;
    drop(guard);
    let _transition = Transition(slot);
    finalize(state)?;
    Ok(take)
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeRecorder(Mutex<Slot>);

#[cfg(test)]
impl FakeRecorder {
    pub(crate) fn install(&self, take: Option<LibraryTake>, test: bool) -> (
        String, std::sync::mpsc::Receiver<()>, Sender<Result<(), String>>,
    ) {
        let (stop_tx, stop) = std::sync::mpsc::channel();
        let (done, finalized) = std::sync::mpsc::channel();
        let id = take.as_ref().map(|t| t.id).unwrap_or_else(uuid::Uuid::new_v4);
        let path = take.as_ref().map_or_else(|| PathBuf::from("other.wav"), LibraryTake::path);
        let mut guard = self.0.lock().unwrap();
        assert!(!guard.busy && guard.running.is_none());
        guard.running = Some(RecState {
            library: take, stop_tx, finalized, private: None, path, test, since: std::time::Instant::now(),
        });
        (id.to_string(), stop, done)
    }

    pub(crate) fn finish(&self, dir: &Path, actor: &str, id: &str) -> Result<LibraryTake, String> {
        finish_session(&self.0, dir, actor, id)
    }
}

pub(crate) fn level_saved(dir: &Path, name: &str, revision: &str) -> Result<String, String> {
    let voice = library::level_expected(dir, name, Some(revision))?;
    Ok(voice["revision"].as_str().expect("voice revision").to_owned())
}

pub(crate) fn pin_saved(dir: &Path, name: &str, revision: &str) -> Result<std::fs::File, String> {
    let guard = library::read_lock(dir, name)?;
    if library::voice_revision(dir, name)? != revision {
        return Err(library::CHANGED.into());
    }
    Ok(guard)
}

fn deliver(heard: Vec<f32>, sr: u32, failed: bool, private: Option<&Mutex<PrivatePcm>>, library: bool) {
    if let Some(private) = private {
        private.lock().unwrap_or_else(|p| p.into_inner()).append(&heard, sr, failed);
    } else if !library {
        if let Some(to) = tap_cell().lock().expect("tap").as_ref() {
            let _ = to.send(heard);
        }
    }
}

fn begin(path: Option<&Path>, input: Input, test: bool, private: Option<Arc<Mutex<PrivatePcm>>>, library: Option<LibraryTake>) -> Result<(), String> {
    let mut guard = recorder().lock().map_err(|_| "recorder poisoned".to_string())?;
    if guard.busy {
        return Err(t!("record-busy"));
    }
    if let Some(running) = guard.running.as_ref() {
        // A real recording (a voice recording, or Live listening) is never interrupted. A test recording only holds the
        // microphone until a real recording starts, so any new recording — a real one, or another test — reclaims it:
        // this lets a fresh check take over a check left running by a page reload instead of dead-ending on "busy".
        if !running.test || private.is_some() || library.is_some() {
            return Err(t!("record-busy"));
        }
    }
    guard.busy = true;
    let old = guard.running.take();
    drop(guard);
    let result = old.map(finalize).transpose()
        .and_then(|_| open(path, input, test, private, library));
    let mut guard = recorder().lock().expect("recorder");
    guard.busy = false;
    guard.running = Some(result?);
    Ok(())
}

fn open(path: Option<&Path>, input: Input, test: bool, private: Option<Arc<Mutex<PrivatePcm>>>, library: Option<LibraryTake>) -> Result<RecState, String> {
    let memory = path.is_none();
    let path = path.unwrap_or(Path::new(""));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let path_buf = path.to_path_buf();
    let thread_path = path_buf.clone();
    let reservation = if !test && private.is_none() && library.is_none() {
        let dir = path.parent().ok_or(library::CHANGED)?;
        let name = path.file_stem().and_then(|s| s.to_str()).ok_or(library::CHANGED)?;
        let writers = namespace::writers(dir, [name])?;
        let bundle = library::lock(dir, name)?;
        namespace::vacant(dir, name)?;
        Some((writers, bundle))
    } else {
        None
    };
    let open_wav = move |path: &Path, spec| {
        let file = if test { std::fs::File::create(path) } else { std::fs::File::create_new(path) }?;
        hound::WavWriter::new(std::io::BufWriter::new(file), spec)
    };
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let (done, finalized) = std::sync::mpsc::channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let library_capture = library.is_some();
    let device = match input {
        Input::Device(device) => device,
        #[cfg(test)]
        Input::Synthetic(first, tail, failed) => {
            let capture = private.clone();
            deliver(first, 16000, false, capture.as_deref(), library_capture);
            std::thread::spawn(move || {
                stop_rx.recv().unwrap();
                deliver(tail, 16000, failed, capture.as_deref(), library_capture);
                done.send(if failed { Err("capture failed".into()) } else { Ok(()) }).unwrap();
            });
            return Ok(RecState { stop_tx, finalized, private, library, path: path_buf, test, since: std::time::Instant::now() });
        }
    };
    if let Ok(file) = std::env::var("SPEECH_STUDIO_MIC_FILE") {
        if private.is_some() {
            return Err("file input unavailable for dictation".into());
        }
        let (samples, sr) = crate::audio::wavio::read_mono_f32(std::path::Path::new(&file))?;
        tracing::warn!("the microphone is the file {file} (SPEECH_STUDIO_MIC_FILE)");
        let spec = hound::WavSpec { channels: 1, sample_rate: sr, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut writer = open_wav(&thread_path, spec).map_err(|e| t!("record-create-wav", error = e.to_string()))?;
        rate_cell().store(sr, Ordering::Relaxed);
        std::thread::spawn(move || {
            let step = (sr / 10).max(1) as usize;
            let silence = vec![0.0f32; step];
            let mut at = 0;
            while stop_rx.try_recv().is_err() {
                let chunk = if at < samples.len() { &samples[at..(at + step).min(samples.len())] } else { &silence[..] };
                at += step;
                for &v in chunk {
                    if let Err(e) = writer.write_sample((v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16) {
                        let _ = done.send(Err(e.to_string()));
                        return;
                    }
                }
                peak_cell().store(chunk.iter().fold(0f32, |m, v| m.max(v.abs())).min(1.0).to_bits(), Ordering::Relaxed);
                if !library_capture {
                    if let Some(to) = tap_cell().lock().ok().as_deref().and_then(Option::as_ref) {
                        let _ = to.send(chunk.to_vec());
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let result = writer.finalize().map_err(|e| e.to_string());
            drop(reservation);
            let _ = done.send(result);
        });
        return Ok(RecState { stop_tx, finalized, private, library, path: path_buf, test, since: std::time::Instant::now() });
    }

    let capture = private.clone();
    std::thread::spawn(move || {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let host = cpal::default_host();
        let wanted = device;
        let device = match &wanted {
            Some(name) => host.input_devices().ok().and_then(|mut it| it.find(|d| device_name(d).is_some_and(|n| &n == name))),
            None => host.default_input_device(),
        };
        let Some(device) = device else {
            let missing = match &wanted {
                Some(name) => t!("record-mic-not-found", name = name.clone()),
                None => t!("record-no-mic"),
            };
            let _ = ready_tx.send(Err(missing));
            return;
        };
        let supported = match device.default_input_config() {
            Ok(c) => c,
            Err(e) => { let _ = ready_tx.send(Err(t!("record-mic-config", error = e.to_string()))); return; }
        };
        let fmt = supported.sample_format();
        let ch = (supported.channels() as usize).max(1);
        let sr = supported.sample_rate();
        let config: cpal::StreamConfig = supported.into();
        let spec = hound::WavSpec { channels: 1, sample_rate: sr, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let writer = match (!memory).then(|| open_wav(&thread_path, spec)).transpose() {
            Ok(w) => Arc::new(Mutex::new(w)),
            Err(e) => { let _ = ready_tx.send(Err(t!("record-create-wav", error = e.to_string()))); return; }
        };
        let emit_every = (sr / 20).max(1) as usize;
        if !memory {
            rate_cell().store(sr, Ordering::Relaxed);
        }

        let capture_failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        macro_rules! cb {
            ($ty:ty, $to_f:expr) => {{
                let w = writer.clone();
                let failure = capture_failed.clone();
                let private = capture.clone();
                let mut peak = 0f32;
                let mut frames = 0usize;
                move |data: &[$ty], _: &cpal::InputCallbackInfo| {
                    let mut heard = Vec::with_capacity(data.len() / ch);
                    let mut failed = false;
                    if let Ok(mut g) = w.lock() {
                        if memory || g.is_some() {
                            for frame in data.chunks(ch) {
                                let mono = frame.iter().map(|&s| $to_f(s)).sum::<f32>() / ch as f32;
                                peak = peak.max(mono.abs());
                                failed |= !mono.is_finite();
                                if let Some(wr) = g.as_mut() {
                                    failed |= wr.write_sample((mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).is_err();
                                }
                                heard.push(mono);
                            }
                        }
                    }
                    if failed {
                        failure.store(true, Ordering::Relaxed);
                    }
                    deliver(heard, sr, failed, private.as_deref(), library_capture);
                    if private.is_some() {
                        return;
                    }
                    frames += data.len() / ch;
                    if frames >= emit_every {
                        peak_cell().store(peak.min(1.0).to_bits(), Ordering::Relaxed);
                        peak = 0.0;
                        frames = 0;
                    }
                }
            }};
        }
        let errors = capture.clone();
        let stream_failed = capture_failed.clone();
        let err_fn = move |e| {
            stream_failed.store(true, Ordering::Relaxed);
            if let Some(pcm) = &errors {
                pcm.lock().unwrap_or_else(|p| p.into_inner()).failed = true;
            } else {
                eprintln!("microphone stream error: {e}");
            }
        };
        let built = match fmt {
            cpal::SampleFormat::F32 => device.build_input_stream(config, cb!(f32, |s: f32| s), err_fn, None),
            cpal::SampleFormat::I16 => device.build_input_stream(config, cb!(i16, |s: i16| s as f32 / i16::MAX as f32), err_fn, None),
            cpal::SampleFormat::U16 => device.build_input_stream(config, cb!(u16, |s: u16| (s as f32 - 32768.0) / 32768.0), err_fn, None),
            other => { let _ = ready_tx.send(Err(t!("record-format-unsupported", format = format!("{other:?}")))); return; }
        };
        let stream = match built {
            Ok(s) => s,
            Err(e) => { let _ = ready_tx.send(Err(t!("record-mic-open", error = e.to_string()))); return; }
        };
        if let Err(e) = stream.play() {
            let _ = ready_tx.send(Err(t!("record-mic-start", error = e.to_string())));
            return;
        }
        let _ = ready_tx.send(Ok(()));
        let _ = stop_rx.recv();
        drop(stream);
        let result = writer.lock().map_err(|_| "writer unavailable".to_owned())
            .and_then(|mut writer| match writer.take() {
                Some(w) => w.finalize().map_err(|e| e.to_string()),
                None if memory => Ok(()),
                None => Err("writer unavailable".into()),
            }).and_then(|_| if capture_failed.load(Ordering::Relaxed) { Err("capture failed".into()) } else { Ok(()) });
        drop(reservation);
        let _ = done.send(result);
    });

    match ready_rx.recv().map_err(|e| e.to_string())? {
        Ok(()) => Ok(RecState { stop_tx, finalized, private, library, path: path_buf, test, since: std::time::Instant::now() }),
        Err(e) => Err(e),
    }
}

/// The microphone in use now: whether it is a microphone test, and how long it has been on.
pub fn in_use() -> Option<(bool, std::time::Duration)> {
    capture_state(None).map(|(test, elapsed, _)| (test, elapsed))
}

pub(crate) fn capture_state(owner: Option<(&Path, &str)>) -> Option<(bool, std::time::Duration, Option<String>)> {
    recorder().lock().ok()?.capture_state(owner)
}

impl Slot {
    fn capture_state(&self, owner: Option<(&Path, &str)>) -> Option<(bool, std::time::Duration, Option<String>)> {
        let running = self.running.as_ref()?;
        let session = owner.and_then(|(dir, actor)| {
            running.library.as_ref()
                .filter(|take| !running.test && actor.starts_with("window:") && take.matches(dir, actor, None))
                .map(|take| take.id.to_string())
        });
        Some((running.test, running.since.elapsed(), session))
    }
}

/// Остановить запись → путь к готовому WAV.
pub fn stop() -> Result<std::path::PathBuf, String> {
    stop_matching(None, None)
}

/// Остановить запись, только если пишется именно `path`: чужая запись (проект Listening, разговор Live) идёт дальше.
pub fn stop_only(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    stop_matching(Some(path), None)
}

fn stop_matching(path: Option<&Path>, owner: Option<&Arc<Mutex<PrivatePcm>>>) -> Result<PathBuf, String> {
    let mut guard = recorder().lock().map_err(|_| "recorder poisoned")?;
    if guard.busy {
        return Err(t!("record-busy"));
    }
    let running = guard.running.as_ref().ok_or_else(|| t!("record-not-recording"))?;
    let matches = match (&running.private, owner) {
        (None, None) => path.is_none_or(|expected| expected == running.path),
        (Some(actual), Some(expected)) => Arc::ptr_eq(actual, expected),
        _ => false,
    };
    if !matches || running.library.is_some() {
        return Err(t!("record-test-other"));
    }
    let state = guard.running.take().unwrap();
    guard.busy = true;
    drop(guard);
    let _transition = Transition(recorder());
    finalize(state)
}

fn finalize(st: RecState) -> Result<PathBuf, String> {
    st.stop_tx.send(()).map_err(|e| e.to_string())?;
    let result = st.finalized.recv().map_err(|e| e.to_string())?;
    if st.private.is_none() {
        peak_cell().store(0, Ordering::Relaxed);
    }
    result?;
    if let Some(pcm) = st.private {
        if pcm.lock().map_err(|_| "pcm poisoned")?.failed {
            return Err("capture failed".into());
        }
    }
    Ok(st.path)
}

/// Below −60 dBFS over the whole take: a microphone the system keeps closed or a muted one writes zeros, not an error.
pub const SILENT_PEAK: f32 = 0.001;

/// The loudest sample of a recorded WAV, 0..1.
pub fn peak(path: &std::path::Path) -> Result<f32, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    sample_peak(&mut r)
}

fn sample_peak<R: std::io::Read>(reader: &mut hound::WavReader<R>) -> Result<f32, String> {
    reader.samples::<i16>().try_fold(0f32, |peak, sample| {
        let value = sample.map_err(|e| e.to_string())?;
        Ok(peak.max((value as f32 / i16::MAX as f32).abs()))
    })
}

pub(crate) const OFFICIAL_UNIT: &str = "official-voices";
pub(crate) const OFFICIAL_FILE: &str = "voices.json";

// Пак голосов VibeVoice (HF) закреплён коммитом: размер и SHA-256 (lfs.oid) — этой ревизии.
const VOICE_PACK_URL: &str = "https://huggingface.co/datasets/nerualdreming/VibeVoice/resolve/5c884b3cbdc932c39a5167951c4072120e1a0310/voice-pack.zip";
const VOICE_PACK_SIZE: u64 = 104_685_334;
const VOICE_PACK_SHA256: &str = "682e73c189dbe9bc66fc35bc8fb29438641155957a917a7cc914f2f176a65264";

// Датасет доп-голосов (mp3+txt пары) закреплён коммитом: список и файлы одной ревизии. У mp3 (LFS) есть SHA-256,
// у txt (обычные файлы git, по SHA-256 Hugging Face их не описывает) — точный размер.
// Хозяин датасета переписывает историю force-push'ем, и закреплённый коммит пропадает — HF отвечает на него 404.
// Поэтому ревизия спрашивается у HF при каждом обращении к каталогу, а этот коммит остаётся запасным.
const VOICES_DATASET: &str = "nerualdreming/russia_voices";
const VOICES_REVISION: &str = "343e91b68909798d799133dadd00a016b2c0cd5d";
/// Корень API Hugging Face; в тестах подставляется адрес поддельного сервера.
const HF_API: &str = "https://huggingface.co";

/// The API root actually used: hf-mirror.com when the mirror is on, else huggingface.co. Pinned commits, sizes and
/// SHA-256 are unchanged, so only the host differs.
fn hf_api() -> &'static str {
    if crate::setup::hf_mirror_on() {
        crate::setup::HF_MIRROR_ORIGIN
    } else {
        HF_API
    }
}
/// Больше этого голос датасета не бывает (самый крупный ~10 МБ).
const VOICE_FILE_LIMIT: u64 = 64 * 1024 * 1024;

fn hf_client() -> Result<reqwest::blocking::Client, String> {
    dub_llm::net::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| format!("http: {e}"))
}

fn revision_of(dataset: &serde_json::Value) -> Option<String> {
    let sha = dataset.get("sha")?.as_str()?;
    (sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then(|| sha.to_string())
}

/// Ревизия датасета из ответа HF: закреплённый коммит может быть переписан, поэтому ревизия спрашивается у HF.
fn current_revision(client: &reqwest::blocking::Client, api: &str) -> Result<String, String> {
    let url = format!("{api}/api/datasets/{VOICES_DATASET}");
    let resp = client.get(&url).send().and_then(|r| r.error_for_status()).map_err(|e| format!("{url}: {e}"))?;
    let v: serde_json::Value = resp.json().map_err(|e| format!("{url}: {e}"))?;
    revision_of(&v).ok_or_else(|| format!("{url}: no commit in the answer"))
}

/// Файл датасета по ревизии, с которой собран каталог.
fn file_url(api: &str, path: &str, revision: &str) -> String {
    let path = path.replace('%', "%25").replace('?', "%3F").replace('#', "%23");
    format!("{api}/datasets/{VOICES_DATASET}/resolve/{revision}/{path}")
}

/// Следующая страница списка файлов HF: заголовок `Link: <…>; rel="next"`.
fn next_page(headers: &reqwest::header::HeaderMap, api: &str, tree: &str) -> Result<Option<String>, String> {
    for link in headers.get_all("link") {
        for part in link.to_str().map_err(|e| format!("Link: {e}"))?.split(',') {
            let (url, rel) = part.split_once(';').ok_or("invalid dataset page link")?;
            if !rel.split(';').any(|p| p.trim() == "rel=\"next\"" || p.trim() == "rel=next") {
                continue;
            }
            let url = url.trim().strip_prefix('<').and_then(|s| s.strip_suffix('>')).ok_or("invalid dataset page URL")?;
            // A mirror can forward HF's Link verbatim. Only the cursor belongs to the next request.
            let page = reqwest::Url::parse(api).and_then(|base| base.join(url)).map_err(|e| format!("Link: {e}"))?;
            if page.path() != tree || page.fragment().is_some() {
                return Err("dataset page changed revision or path".into());
            }
            let query = page.query().ok_or("dataset page without a query")?;
            return Ok(Some(format!("{api}{tree}?{query}")));
        }
    }
    Ok(None)
}

/// Каждый файл датасета -> (размер, SHA-256 для LFS): аудио (mp3/wav) лежит в LFS с SHA-256, txt — обычный файл git,
/// по SHA-256 не описан, только размер.
fn files_of(items: &[serde_json::Value]) -> std::collections::HashMap<&str, (u64, Option<&str>)> {
    let mut files = std::collections::HashMap::new();
    for it in items {
        let Some(path) = it.get("path").and_then(|p| p.as_str()) else { continue };
        if let Some(lfs) = it.get("lfs") {
            if let (Some(sha), Some(size)) = (lfs.get("oid").and_then(|o| o.as_str()), lfs.get("size").and_then(|s| s.as_u64())) {
                files.insert(path, (size, Some(sha)));
                continue;
            }
        }
        if let Some(size) = it.get("size").and_then(|s| s.as_u64()) {
            files.insert(path, (size, None));
        }
    }
    files
}

/// Голоса каталога: строки metadata.jsonl, обогащённые списком файлов датасета — размер и SHA-256 аудио (mp3 или wav)
/// и размер txt рядом. Строка без своего аудиофайла в датасете в каталог не попадает.
#[derive(Debug)]
struct VoiceMetadata {
    file: String,
    name: Option<String>,
    gender: Option<String>,
    age_group: Option<String>,
    language: Option<String>,
    description: Option<String>,
    duration_s: Option<f64>,
    birth_year: Option<u32>,
}

impl VoiceMetadata {
    /// Read a metadata row field by field: a value of the wrong type is absent for that field, never a reason to
    /// drop the voice. Only the audio file name is required to be a string.
    fn from_json(row: &serde_json::Value) -> Option<Self> {
        let file = row.get("file")?.as_str()?.trim().to_string();
        let text = |key: &str| row.get(key).and_then(|v| v.as_str()).map(str::to_string);
        let number = |key: &str| match row.get(key) {
            Some(serde_json::Value::Number(n)) => n.as_f64(),
            Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let year = number("birth_year").and_then(|n| {
            (n.fract() == 0.0 && n >= 0.0 && n <= u32::MAX as f64).then_some(n as u32)
        });
        Some(Self {
            file,
            name: text("name"),
            gender: text("gender"),
            age_group: text("age_group"),
            language: text("language"),
            description: text("description"),
            duration_s: number("duration_s"),
            birth_year: year,
        })
    }
}

fn text_field(value: Option<&str>) -> serde_json::Value {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or(serde_json::Value::Null, |s| serde_json::Value::String(s.to_string()))
}

fn lower_field(value: Option<&str>) -> serde_json::Value {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or(serde_json::Value::Null, |s| serde_json::Value::String(s.to_ascii_lowercase()))
}

fn audio_ext<'a>(file: &'a str, name: &str) -> Result<&'a str, String> {
    let (stem, ext) = file.rsplit_once('.').ok_or_else(|| t!("voices-bad-name"))?;
    if stem != name || !library::AUDIO_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
        return Err(t!("voices-bad-name"));
    }
    Ok(ext)
}

fn voices_of(items: &[serde_json::Value], meta: &[VoiceMetadata], api: &str, revision: &str) -> Vec<serde_json::Value> {
    let files = files_of(items);
    let mut voices: Vec<serde_json::Value> = meta
        .iter()
        .filter_map(|row| {
            let file = row.file.trim();
            let (name, _) = file.rsplit_once('.')?;
            if name.contains("..") || library::check_name(name).ok()? != name || audio_ext(file, name).is_err() {
                return None;
            }
            let (size, sha256) = files.get(file).copied()?;
            let txt = files.get(format!("{name}.txt").as_str());
            let display_name = row.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(name);
            Some(serde_json::json!({
                "name": name,
                "file": file,
                "displayName": display_name,
                "gender": lower_field(row.gender.as_deref()),
                "age_group": lower_field(row.age_group.as_deref()),
                "language": lower_field(row.language.as_deref()),
                "description": text_field(row.description.as_deref()),
                "duration_s": row.duration_s.filter(|d| d.is_finite() && *d >= 0.0),
                "birth_year": row.birth_year,
                "url": file_url(api, file, revision),
                "size": size,
                "sha256": sha256,
                "txt_size": txt.map(|(size, _)| size),
                "txt_sha256": txt.and_then(|(_, sha)| *sha),
            }))
        })
        .collect();
    voices.sort_by(|a, b| a["displayName"].as_str().cmp(&b["displayName"].as_str()));
    voices
}

/// Строки metadata.jsonl датасета (обычный файл git): по строке на голос. Битые строки пропускаются (ревизия
/// закреплена, но лучше отдать остальной каталог, чем уронить весь).
fn fetch_metadata(client: &reqwest::blocking::Client, api: &str, revision: &str, size: Option<u64>) -> Result<Vec<VoiceMetadata>, String> {
    let url = file_url(api, "metadata.jsonl", revision);
    if let Some(size) = size {
        let mut data = Vec::new();
        match speech_setup::stream_public_xet(&url, size, 0, &|| crate::jobs::check_cancelled().is_err(), |b| {
            data.extend_from_slice(b);
            Ok(())
        }) {
            Ok(true) => return Ok(metadata_rows(std::str::from_utf8(&data).map_err(|e| e.to_string())?)),
            Ok(false) => {}
            Err(e) if e.code == "network" => crate::jobs::check_cancelled()?,
            Err(e) => return Err(e.detail),
        }
    }
    let bytes = client
        .get(&url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("{url}: {e}"))?
        .bytes()
        .map_err(|e| format!("{url}: {e}"))?;
    let text = std::str::from_utf8(&bytes).map_err(|e| format!("{url}: {e}"))?;
    Ok(metadata_rows(text))
}

fn metadata_rows(text: &str) -> Vec<VoiceMetadata> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| match serde_json::from_str::<serde_json::Value>(line) {
            Ok(v) => VoiceMetadata::from_json(&v),
            Err(e) => {
                tracing::warn!("voices catalog: a metadata line is not JSON, skipped: {e}");
                None
            }
        })
        .collect()
}

/// Фильтры каталога голосов (окно и MCP отдают один и тот же отбор): пол, возраст (adult/child), язык (ISO 639-1),
/// длительность в секундах и поиск по имени и описанию. Пустое поле — без ограничения по нему.
#[derive(Default)]
pub struct CatalogFilter {
    pub gender: Option<String>,
    pub age_group: Option<String>,
    pub language: Option<String>,
    pub query: Option<String>,
    pub min_duration: Option<f64>,
    pub max_duration: Option<f64>,
}

/// Отобрать голоса каталога по фильтрам. Регистр для языка/пола/возраста и поиска не важен.
pub fn filter_catalog(voices: &[serde_json::Value], f: &CatalogFilter) -> Vec<serde_json::Value> {
    let eq = |value: Option<&str>, want: &Option<String>| match want {
        Some(w) if !w.trim().is_empty() => value.is_some_and(|v| v.eq_ignore_ascii_case(w.trim())),
        _ => true,
    };
    let query = f.query.as_deref().map(str::trim).filter(|q| !q.is_empty()).map(str::to_lowercase);
    voices
        .iter()
        .filter(|v| {
            eq(v["gender"].as_str(), &f.gender)
                && eq(v["age_group"].as_str(), &f.age_group)
                && eq(v["language"].as_str(), &f.language)
                && f.min_duration.is_none_or(|lo| v["duration_s"].as_f64().is_some_and(|d| d >= lo))
                && f.max_duration.is_none_or(|hi| v["duration_s"].as_f64().is_some_and(|d| d <= hi))
                && query.as_ref().is_none_or(|q| {
                    [v["displayName"].as_str(), v["name"].as_str(), v["description"].as_str()]
                        .into_iter()
                        .flatten()
                        .any(|s| s.to_lowercase().contains(q))
                })
        })
        .cloned()
        .collect()
}

struct CachedCatalog {
    api: String,
    voices: serde_json::Value,
    revision: String,
}

/// Каталог с `api` (HF или поддельный сервер в тестах): ревизия спрашивается у него, запасная — закреплённый коммит.
fn fetch_catalog(client: &reqwest::blocking::Client, api: &str, required: Option<&str>) -> Result<(serde_json::Value, String), String> {
    static CACHE: Mutex<Option<CachedCatalog>> = Mutex::new(None);
    let (revision, cause) = match current_revision(client, api) {
        Ok(revision) => (revision, None),
        Err(e) => {
            tracing::warn!("voices: the dataset revision is not asked for ({e}); the pinned commit is tried");
            (VOICES_REVISION.to_string(), Some(e))
        }
    };
    if required.is_some_and(|r| r != revision) {
        return Err("refresh_catalog".into());
    }
    let fallback_reason = cause.as_ref().map(|_| "revision_unavailable");
    if let Some(cached) = CACHE.lock().map_err(|_| "catalog cache poisoned")?.as_ref() {
        if cached.revision == revision && cached.api == api {
            let mut catalog = cached.voices.clone();
            catalog["fallback_reason"] = serde_json::json!(fallback_reason);
            return Ok((catalog, revision));
        }
    }
    // when the revision lookup failed, the cause goes back to the window with whatever failed next
    let note = |error: String| match &cause {
        Some(cause) => format!("{error}; the dataset revision was not read: {cause}"),
        None => error,
    };
    let tree = format!("/api/datasets/{VOICES_DATASET}/tree/{revision}");
    let mut url = Some(format!("{api}{tree}?recursive=1"));
    let mut pages = std::collections::HashSet::new();
    let mut paths = std::collections::HashSet::new();
    let mut items: Vec<serde_json::Value> = Vec::new();
    while let Some(page) = url.take() {
        if !pages.insert(page.clone()) {
            return Err(note(t!("voices-list-endless", page = page.clone())));
        }
        let resp = client.get(&page).send().and_then(|r| r.error_for_status()).map_err(|e| note(format!("{page}: {e}")))?;
        url = next_page(resp.headers(), api, &tree).map_err(note)?;
        let chunk: Vec<serde_json::Value> = resp.json().map_err(|e| note(t!("voices-not-file-list", page = page.clone(), error = e.to_string())))?;
        if paths.len() + chunk.len() > 100_000 || (chunk.is_empty() && url.is_some()) {
            return Err(note(t!("voices-list-endless", page = page.clone())));
        }
        for item in chunk {
            let path = item["path"].as_str().filter(|p| !p.is_empty()).ok_or_else(|| note(format!("{page}: invalid path")))?;
            if !paths.insert(path.to_owned()) {
                return Err(note(format!("{page}: duplicate path {path}")));
            }
            if item["type"] == "directory" {
                continue;
            }
            if item["type"] != "file" || !item["size"].is_u64() {
                return Err(note(format!("{page}: invalid file {path}")));
            }
            let lfs = &item["lfs"];
            if !lfs.is_null() && (lfs["size"] != item["size"]
                || !lfs["oid"].as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())))
            {
                return Err(note(format!("{page}: invalid LFS metadata for {path}")));
            }
            items.push(item);
        }
    }
    let metadata_size = items.iter().find(|item| item["path"] == "metadata.jsonl").and_then(|item| item["size"].as_u64());
    let meta = fetch_metadata(client, api, &revision, metadata_size).map_err(note)?;
    let voices = voices_of(&items, &meta, api, &revision);
    if voices.is_empty() {
        return Err(note(format!("{api}: no valid voice in metadata.jsonl")));
    }
    let mut names = std::collections::HashSet::new();
    for voice in &voices {
        let name = voice["name"].as_str().expect("a catalog name");
        if !names.insert(name.to_uppercase()) {
            return Err(note(format!("{api}: ambiguous voice name {name}")));
        }
    }
    let v = serde_json::json!({ "voices": voices, "revision": revision, "fallback_reason": fallback_reason });
    *CACHE.lock().map_err(|_| "catalog cache poisoned")? = Some(CachedCatalog {
        api: api.to_owned(), voices: v.clone(), revision: revision.clone(),
    });
    Ok((v, revision))
}

/// Каталог доп-голосов из HF-датасета: по строке metadata.jsonl на голос ({name, file, displayName, gender,
/// age_group, language, description, duration_s, birth_year, url, size, sha256, txt_size}), размер и SHA-256 аудио —
/// из списка файлов датасета. Снимок переиспользуется только после сверки ревизии и источника.
pub fn catalog() -> Result<serde_json::Value, String> {
    fetch_catalog(&hf_client()?, hf_api(), None).map(|(voices, _)| voices)
}

fn fetch_checked(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &std::path::Path,
    size: u64,
    sha256: Option<&str>,
    progress: &dyn Fn(u64),
) -> Result<(), String> {
    let part = checked_part(client, url, dest, size, sha256, progress)?;
    std::fs::rename(&part, dest).map_err(|e| format!("{}: {e}", dest.display()))
}

fn checked_part(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &Path,
    size: u64,
    sha256: Option<&str>,
    progress: &dyn Fn(u64),
) -> Result<PathBuf, String> {
    use std::io::{Read, Write};
    // a part belongs to one dataset revision: the same transcript path in another revision is other content, and a part
    // kept across revisions would be mixed with (or published as) the wrong one
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("");
    let revision = url.split("/resolve/").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or("pinned");
    let part = dest.with_extension(format!("{ext}.{revision}.part"));
    // a part of the naming from before the revision was in it belongs to no known revision: it is never resumed,
    // so it is dropped here instead of staying as litter
    let legacy = dest.with_extension(format!("{ext}.part"));
    if let Err(e) = std::fs::remove_file(&legacy) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(format!("{}: {e}", legacy.display()));
        }
    }
    // a dropped connection is taken up again where it stopped, a few times; the part stays for the next try too
    let mut tries = 0;
    loop {
        crate::jobs::check_cancelled()?;
        tries += 1;
        let on_disk = match std::fs::symlink_metadata(&part) {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => return Err(format!("{}: not a regular file", part.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(format!("{}: {e}", part.display())),
        };
        // a part longer than the file is not this file's (an earlier version of it): it is downloaded anew
        if on_disk > size {
            std::fs::remove_file(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        }
        let have = if on_disk > size { 0 } else { on_disk };
        // a part already whole (the last try broke off before it took its name) is checked as it is: asked for the
        // rest, a server answers there is none
        if size > 0 && have == size {
            break;
        }
        if tries == 1 && have < size {
            let mut output = None;
            let mut written = have;
            let transfer = speech_setup::stream_public_xet(url, size, have,
                &|| crate::jobs::check_cancelled().is_err(), |bytes| {
                    if output.is_none() {
                        output = Some(std::fs::OpenOptions::new().create(true).append(true).open(&part)?);
                    }
                    if let Some(file) = &mut output { file.write_all(bytes)?; }
                    written += bytes.len() as u64;
                    progress(written);
                    Ok(())
                });
            drop(output);
            crate::jobs::check_cancelled()?;
            match transfer {
                Ok(true) => break,
                Ok(false) => {}
                Err(e) if e.code == "network" => {
                    tracing::warn!("Voice Xet unavailable; resuming pinned HTTP transfer");
                    if written > have { continue; }
                }
                Err(e) => return Err(e.detail),
            }
        }
        let got = (|| -> Result<u64, String> {
            let mut req = client.get(url);
            if have > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
            }
            let mut resp = req.send().and_then(|r| r.error_for_status()).map_err(|e| format!("{url}: {e}"))?;
            let resumed = have > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            let mut f = if resumed {
                std::fs::OpenOptions::new().append(true).open(&part).map_err(|e| format!("{}: {e}", part.display()))?
            } else {
                std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?
            };
            let mut got = if resumed { have } else { 0 };
            let mut buf = [0u8; 1 << 16];
            loop {
                crate::jobs::check_cancelled()?;
                let n = resp.read(&mut buf).map_err(|e| format!("{url}: {e}"))?;
                if n == 0 {
                    break;
                }
                got += n as u64;
                if got > size {
                    drop(f);
                    std::fs::remove_file(&part).map_err(|e| format!("{}: {e}", part.display()))?;
                    return Ok(got);
                }
                f.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", part.display()))?;
                progress(got);
            }
            f.flush().map_err(|e| format!("{}: {e}", part.display()))?;
            Ok(got)
        })();
        crate::jobs::check_cancelled()?;
        match got {
            Ok(got) if got == size => break,
            Ok(got) if got > size => return Err(t!("voices-too-large", url = url.to_string(), size = size)),
            Ok(got) if tries >= FETCH_TRIES => return Err(t!("voices-size-mismatch", url = url.to_string(), got = got, size = size)),
            Err(e) if tries >= FETCH_TRIES => return Err(t!("voices-fetch-failed", error = e, tries = tries as i64)),
            _ => {
                tracing::warn!("voices: {url} broke off, taken up again where it stopped (try {tries} of {FETCH_TRIES})");
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
    }
    if let Some(want) = sha256 {
        let got = crate::setup::sha256_file(&part, &|| false).map_err(|e| format!("{}: {e}", part.display()))?
            .ok_or_else(|| format!("{}: SHA-256 cancelled", part.display()))?;
        if !got.eq_ignore_ascii_case(want) {
            std::fs::remove_file(&part).map_err(|e| format!("{}: {e}", part.display()))?;
            return Err(t!("voices-sha-mismatch", url = url.to_string(), got = got.clone(), want = want.to_string()));
        }
    }
    Ok(part)
}

/// How many times a download that broke off is taken up again before it is given up.
const FETCH_TRIES: u32 = 3;

/// Скачать один голос датасета (mp3 + txt, если он есть) в каталог голосов, сверив с каталогом ревизии, с которой он собран.
pub fn fetch_voice(dir: &std::path::Path, name: &str) -> Result<(), String> {
    type Prepare = fn(&Path, &serde_json::Value, &str) -> Result<(), String>;
    fetch_voice_at(dir, name, None, None::<Prepare>, &hf_client()?, hf_api())
        .map_err(|error| library::install_error(dir, error))
}

pub(crate) fn fetch_voice_snapshot(
    dir: &std::path::Path,
    name: &str,
    required: Option<&str>,
    prepare_card: impl FnOnce(&std::path::Path, &serde_json::Value, &str) -> Result<(), String>,
) -> Result<(), String> {
    fetch_voice_at(dir, name, required, Some(prepare_card), &hf_client()?, hf_api())
        .map_err(|error| library::install_error(dir, error))
}

fn fetch_voice_at(
    dir: &Path,
    name: &str,
    required: Option<&str>,
    prepare_card: Option<impl FnOnce(&Path, &serde_json::Value, &str) -> Result<(), String>>,
    client: &reqwest::blocking::Client,
    api: &str,
) -> Result<(), String> {
    if library::check_name(name)? != name || name.contains("..") {
        return Err(t!("voices-bad-name"));
    }
    library::published(dir, name)?;
    let current = || library::audio_path(dir, name).map(|_| library::voice_revision(dir, name)).transpose();
    let expected = current()?;
    let verify_owner = library::pin_download(dir, name, true)?;
    let (catalog, revision) = fetch_catalog(client, api, required)?;
    if expected.is_some() && !catalog["fallback_reason"].is_null()
        && library::read_card(dir, name)?.source_revision.as_deref() != Some(revision.as_str())
    {
        return Err("revision_unavailable".into());
    }
    let entry = catalog["voices"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["name"] == name)
        .ok_or_else(|| t!("voices-not-in-dataset", name = name.to_string(), dataset = VOICES_DATASET))?;
    let file = entry["file"].as_str().ok_or_else(|| t!("voices-not-in-dataset", name = name.to_string(), dataset = VOICES_DATASET))?;
    let ext = audio_ext(file, name)?.to_ascii_lowercase();
    let size = entry["size"].as_u64().filter(|s| (1..=VOICE_FILE_LIMIT).contains(s))
        .ok_or_else(|| t!("voices-bad-size", name = name.to_string()))?;
    let txt_size = entry["txt_size"].as_u64();
    if txt_size.is_some_and(|s| s > VOICE_FILE_LIMIT) {
        return Err(t!("voices-bad-size", name = format!("{name}.txt")));
    }

    let work = dir.join(library::WORK);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    // Only the resumable parts need exclusion during network I/O.
    let parts = work.join("downloads");
    std::fs::create_dir_all(&parts).map_err(|e| format!("{}: {e}", parts.display()))?;
    let lock_path = parts.join(format!("{name}.lock"));
    let lock = std::fs::File::options().create(true).truncate(false).read(true).write(true).open(&lock_path)
        .map_err(|e| format!("{}: {e}", lock_path.display()))?;
    lock.try_lock().map_err(|e| format!("{}: {e}", lock_path.display()))?;
    let stage = tempfile::Builder::new().prefix("voice-").tempdir_in(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let audio = format!("{name}.{ext}");
    let mut files = Vec::new();
    let download = |remote: &str, local: &str, bytes: u64, hash: Option<&str>| {
        let path = dir.join(local);
        if let Some(digest) = hash {
            if path.try_exists().map_err(|e| e.to_string())? {
                let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
                if !meta.is_file() || crate::model_storage::linked(&meta) {
                    return Err(library::CHANGED.into());
                }
                if meta.len() == bytes {
                    let copy = stage.path().join(format!("{local}.reuse"));
                    std::fs::copy(&path, &copy).map_err(|e| e.to_string())?;
                    let got = crate::setup::sha256_file(&copy, &|| false).map_err(|e| e.to_string())?
                        .ok_or("SHA-256 cancelled")?;
                    if got.eq_ignore_ascii_case(digest) {
                        return Ok(copy);
                    }
                    std::fs::remove_file(copy).map_err(|e| e.to_string())?;
                }
            }
        }
        let url = file_url(api, remote, &revision);
        checked_part(client, &url, &path, bytes, hash, &|_| {})
    };
    let audio_part = download(file, &audio, size, entry["sha256"].as_str())?;
    if let Some(bytes) = txt_size {
        let txt = format!("{name}.txt");
        let part = download(&txt, &txt, bytes, entry["txt_sha256"].as_str())?;
        std::fs::rename(&part, stage.path().join(&txt)).map_err(|e| format!("{}: {e}", part.display()))?;
        files.push(txt);
    }
    std::fs::rename(&audio_part, stage.path().join(&audio)).map_err(|e| format!("{}: {e}", audio_part.display()))?;
    let verify_media = library::pin_download(stage.path(), name, false)?;
    if let Some(prepare) = prepare_card {
        prepare(stage.path(), entry, &revision)?;
        let json = format!("{name}.json");
        let path = stage.path().join(&json);
        if !path.symlink_metadata().map_err(|e| format!("{}: {e}", path.display()))?.is_file() {
            return Err(format!("{}: not a regular card", path.display()));
        }
        let mut card = library::read_card(stage.path(), name)?;
        if card.source_revision.is_none() {
            card.source_revision = Some(revision);
            library::write_card(stage.path(), name, &card)?;
        } else if card.source_revision.as_deref() != Some(revision.as_str()) {
            return Err("card revision does not match the voice".into());
        }
        files.push(json);
    }
    files.push(audio);
    let _bundle = library::lock(dir, name)?;
    if current()? != expected {
        return Err(library::CHANGED.into());
    }
    verify_owner()?;
    verify_media()?;
    crate::jobs::check_cancelled()?;
    library::publish_download(dir, name, stage, &files, library::move_install)
}

/// Скачать пак голосов (VibeVoice) закреплённой ревизии, сверить SHA-256 и распаковать в `dir` (плоско, .mp3+.txt
/// пары). Прогресс -> cb. Пак, который уже лежит у другой программы timoncool (Dub Studio), берётся у неё без закачки.
pub fn download_pack(dir: &std::path::Path, cb: &dyn Fn(serde_json::Value)) -> Result<serde_json::Value, String> {
    install_pack(dir, cb).map_err(|error| library::install_error(dir, error))
}

/// Отказ по JSON-контракту каталога: данные каталога не дают права распаковывать ZIP в библиотеку.
/// Проверяется до любых записей в каталог: отказ не должен создавать `.work` и замки в библиотеке.
pub(crate) fn contract_denial() -> Result<(), String> {
    if let Some(snapshot) = crate::jobs::current_components() {
        match snapshot.acquire(OFFICIAL_UNIT) {
            Ok(lease) => {
                // The JSON data contract does not authorize projecting a ZIP into the library.
                let path = speech_setup::package_catalogue::Root::Voice.destination(OFFICIAL_FILE);
                lease.lookup(&path).map_err(|e| e.to_string())?;
                return Err(format!("archive_unverified: {OFFICIAL_UNIT} {}", lease.generation()));
            }
            Err(e) if e.to_string() == "not_selected" => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn install_pack(dir: &Path, cb: &dyn Fn(serde_json::Value)) -> Result<serde_json::Value, String> {
    contract_denial()?;
    let manifest = pack_files()?;
    publish_official_pack(dir, cb, &manifest, |stage, missing| {
        if let Some(app) = take_pack_from_neighbor(stage, &manifest, missing)? {
            return Ok(Some(app));
        }
        unpack_download(stage, missing, cb)?;
        Ok(None)
    })
}

pub(crate) fn publish_official_pack(
    dir: &Path,
    cb: &dyn Fn(serde_json::Value),
    manifest: &[(&str, u64, &str)],
    supply: impl FnOnce(&Path, &[&str]) -> Result<Option<String>, String>,
) -> Result<serde_json::Value, String> {
    crate::jobs::check_cancelled()?;
    std::fs::create_dir_all(dir).map_err(|e| t!("common-create-dir", path = dir.display().to_string(), error = e.to_string()))?;
    let work = dir.join(library::WORK);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let stage = tempfile::tempdir_in(&work).map_err(|e| e.to_string())?;
    let mut missing = Vec::new();
    let mut reused = std::collections::BTreeMap::new();
    for &(name, size, digest) in manifest {
        crate::jobs::check_cancelled()?;
        let path = dir.join(name);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() && meta.len() == size => {
                let owner = library::InstallFile::open(&path)?;
                if crate::setup::sha256_file(&path, &|| false).map_err(|e| e.to_string())?.as_deref() != Some(digest) {
                    return Err(format!("{name}: {}", library::CHANGED));
                }
                reused.insert(name, owner);
            }
            Ok(_) => return Err(library::CHANGED.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing.push(name),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    // A matching single file is not proof that we own the other half of the pair.
    let (occupied, _) = library::occupied_names_readonly(dir)?;
    for file in &missing {
        let (stem, _) = file.rsplit_once('.').ok_or(library::CHANGED)?;
        if namespace::keys(stem).any(|key| occupied.contains(&key)) {
            return Err(library::CHANGED.into());
        }
    }
    let source = if missing.is_empty() { Some(String::new()) } else { supply(stage.path(), &missing)? };
    crate::jobs::check_cancelled()?;
    library::publish_pack(dir, stage, manifest, &reused)?;
    if let Some(app) = source {
        let count = manifest.len();
        let msg = if app.is_empty() { t!("voices-pack-done", count = count) } else { t!("voices-pack-taken", count = count, app = crate::setup::program_name(&app).to_string()) };
        cb(serde_json::json!({ "stage": "voicepack", "msg": msg, "pct": 100 }));
        return Ok(serde_json::json!({ "extracted": count, "taken_from": (!app.is_empty()).then_some(app) }));
    }
    let count = missing.len();
    cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-done", count = count), "pct": 100 }));
    Ok(serde_json::json!({ "extracted": count }))
}

fn unpack_download(stage: &Path, missing: &[&str], cb: &dyn Fn(serde_json::Value)) -> Result<(), String> {
    cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-downloading"), "pct": 0 }));
    let client = dub_llm::net::builder()
        .timeout(None)
        .build()
        .map_err(|e| format!("http: {e}"))?;
    let zip_path = stage.join("_voice-pack.zip");
    let last = std::sync::Mutex::new(0u64);
    let url = if crate::setup::hf_mirror_on() { crate::setup::mirror_url(VOICE_PACK_URL) } else { VOICE_PACK_URL.to_owned() };
    fetch_checked(&client, &url, &zip_path, VOICE_PACK_SIZE, Some(VOICE_PACK_SHA256), &|got| {
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        if got.saturating_sub(*last) >= 1 << 20 || got == VOICE_PACK_SIZE {
            *last = got;
            cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-downloading"), "pct": (got as f64 / VOICE_PACK_SIZE as f64 * 90.0) }));
        }
    })?;
    cb(serde_json::json!({ "stage": "voicepack", "msg": t!("voices-pack-unpacking"), "pct": 92 }));
    let zf = std::fs::File::open(&zip_path).map_err(|e| t!("voices-open-zip", error = e.to_string()))?;
    let mut zip = zip::ZipArchive::new(zf).map_err(|e| format!("zip: {e}"))?;
    let mut count = 0;
    for i in 0..zip.len() {
        crate::jobs::check_cancelled()?;
        let mut file = zip.by_index(i).map_err(|e| format!("zip[{i}]: {e}"))?;
        if file.is_dir() { continue; }
        let name = std::path::Path::new(file.name().map_err(|e| format!("zip[{i}]: {e}"))?.as_ref())
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
        let Some(name) = name else { continue };
        if !missing.contains(&name.as_str()) { continue; }
        let out = stage.join(&name);
        let mut o = std::fs::File::create_new(&out).map_err(|e| t!("voices-create-file", name = name.clone(), error = e.to_string()))?;
        std::io::copy(&mut file, &mut o).map_err(|e| t!("voices-unpack-file", name = name.clone(), error = e.to_string()))?;
        count += 1;
    }
    drop(zip);
    if count != missing.len() {
        return Err("incomplete voice pack".into());
    }
    Ok(())
}


/// The files of the pack's archive: name, size and SHA-256 of each.
pub(crate) fn pack_files() -> Result<Vec<(&'static str, u64, &'static str)>, String> {
    let mut files = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    for row in include_str!("voice_pack.tsv").lines() {
        let mut fields = row.split('\t');
        let name = fields.next().ok_or("invalid voice pack name")?;
        let size = fields.next().and_then(|s| s.parse::<u64>().ok()).filter(|n| *n > 0)
            .ok_or("invalid voice pack size")?;
        let digest = fields.next().filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("invalid voice pack digest")?;
        if fields.next().is_some() || library::check_name(name)? != name || !names.insert(name.to_uppercase()) {
            return Err("invalid voice pack manifest".into());
        }
        files.push((name, size, digest));
    }
    if files.len() != 100 {
        return Err("incomplete voice pack manifest".into());
    }
    Ok(files)
}

/// The whole pack linked from the `voices` folder of another program that has every file of it (only the pack's own
/// files, each by its SHA-256: the rest of that folder is the person's voices and is not touched); the program's id,
/// or None when no program has all the missing files.
fn take_pack_from_neighbor(stage: &Path, manifest: &[(&str, u64, &str)], missing: &[&str]) -> Result<Option<String>, String> {
    let files: Vec<_> = manifest.iter().copied().filter(|(name, _, _)| missing.contains(name)).collect();
    for neighbor in studio_hub_client::neighbors::current() {
        let theirs = neighbor.data_dir.join("voices");
        if !files.iter().all(|(name, size, _)| theirs.join(name).metadata().is_ok_and(|m| m.len() == *size)) {
            continue;
        }
        for (name, _, sha256) in &files {
            studio_hub_client::neighbors::take_file(&theirs.join(name), &stage.join(name), true, |p| {
                matches!(crate::setup::sha256_file(p, &|| false), Ok(Some(h)) if h == *sha256)
            }).map_err(|e| {
                tracing::error!("voice pack: {name} from {}: {e}", neighbor.app);
                format!("{name}: {}", t!("voice-source-changed"))
            })?;
        }
        return Ok(Some(neighbor.app));
    }
    Ok(None)
}

#[cfg(test)]
pub(crate) static CAPTURE_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn capture_identity_is_private_and_old_stop_cannot_claim_next_take() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let actor = "window:first";
        let recorder = FakeRecorder::default();
        let session = |owner| recorder.0.lock().unwrap().capture_state(owner).unwrap().2;
        let fresh = || LibraryTake::new(dir, "Anna".into(), actor.into()).unwrap();
        let owner = Some((dir, actor));
        let (first, _stop, done) = recorder.install(Some(fresh()), false);
        assert_eq!(session(owner).as_ref(), Some(&first));
        assert_eq!(session(None), None);
        assert_eq!(session(Some((dir, "window:other"))), None);
        assert_eq!(session(Some((dir, "agent"))), None);
        done.send(Ok(())).unwrap();
        recorder.finish(dir, actor, &first).unwrap();
        let (second, stop, done) = recorder.install(Some(fresh()), false);
        assert!(recorder.finish(dir, actor, &first).is_err());
        assert!(recorder.finish(dir, "window:other", &second).is_err());
        assert_eq!(stop.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
        assert_eq!(session(owner).as_ref(), Some(&second));
        done.send(Ok(())).unwrap();
        recorder.finish(dir, actor, &second).unwrap();
        for test in [true, false] {
            let other = FakeRecorder::default();
            let _channels = other.install(None, test);
            assert_eq!(other.0.lock().unwrap().capture_state(owner).unwrap().2, None);
        }
    }
    use dub_llm::test_http::{serve, Reply};

    #[tokio::test]
    async fn cancellation_discards_tail_and_rejects_stale_owner() {
        let _serial = CAPTURE_TEST.lock().await;
        let start = || SampleCapture::start(Input::Synthetic(vec![0.25], vec![0.5], false)).unwrap();
        let capture = start();
        let stale = capture.pcm.clone();
        capture.cancel().unwrap();
        assert!(stale.lock().unwrap().samples.is_empty());
        let next = start();
        assert!(stop_matching(None, Some(&stale)).is_err());
        assert_eq!(next.finish().unwrap(), (vec![0.25, 0.5], 16000));
    }

    #[tokio::test]
    async fn private_stream_excludes_legacy_owners_and_late_taps() {
        let _serial = CAPTURE_TEST.lock().await;
        check_private_stream();
    }

    pub(crate) fn check_private_stream() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("other.wav");
        let synthetic = || Input::Synthetic(vec![0.25], vec![0.5], false);
        let (tx, rx) = std::sync::mpsc::channel();
        tap(Some(tx.clone()));
        let capture = SampleCapture::start(synthetic()).unwrap();
        assert!(super::super::record::stop().is_err());
        assert!(super::super::record::stop_only(Path::new("")).is_err());
        assert!(super::super::record::start(&path, None).is_err());
        assert!(start_test(&path, None).is_err());
        assert!(start_library(root.path(), "Anna".into(), "window:main".into(), None).is_err());
        assert!(Dictation::start(None).is_err());
        assert!(SampleCapture::start(synthetic()).is_err());
        tap(Some(tx));
        assert_eq!(capture.finish().unwrap(), (vec![0.25, 0.5], 16000));
        assert!(rx.try_recv().is_err());
        assert!(!path.exists());
        for test in [true, false] {
            begin(Some(&path), synthetic(), test, None, None).unwrap();
            assert!(SampleCapture::start(synthetic()).is_err());
            assert!(stop_only(&root.path().join("wrong.wav")).is_err());
            assert_eq!(stop_only(&path).unwrap(), path);
            assert_eq!(rx.recv().unwrap(), vec![0.25]);
            assert_eq!(rx.recv().unwrap(), vec![0.5]);
        }
        let take = LibraryTake::new(root.path(), "Anna".into(), "window:main".into()).unwrap();
        let id = take.id.to_string();
        begin(Some(&take.path()), synthetic(), false, None, Some(take)).unwrap();
        assert!(SampleCapture::start(synthetic()).is_err());
        stop_library(root.path(), "window:main", &id).unwrap();
        assert!(rx.try_recv().is_err());
        tap(None);
        let mut dictation = Dictation::synthetic(vec![0.1], vec![], std::time::Duration::ZERO).unwrap();
        assert!(SampleCapture::start(synthetic()).is_err());
        dictation.stop().unwrap();
    }

    fn listing(revision: &str, file: &str, text: bool) -> Vec<Reply> {
        let mut tree = vec![serde_json::json!({"type":"file", "path":file, "size":3})];
        if text {
            let name = file.rsplit_once('.').unwrap().0;
            tree.push(serde_json::json!({"type":"file", "path":format!("{name}.txt"), "size":4}));
        }
        vec![
            Reply::json(200, &serde_json::json!({"sha":revision}).to_string()),
            Reply::json(200, &serde_json::to_string(&tree).unwrap()),
            Reply::json(200, &serde_json::json!({"file":file}).to_string()),
        ]
    }

    fn card(stage: &Path, entry: &serde_json::Value, revision: &str) -> Result<(), String> {
        let card = library::VoiceCard { source_revision: Some(revision.into()), ..Default::default() };
        library::write_card(stage, entry["name"].as_str().unwrap(), &card)
    }

    #[test]
    fn a_new_listing_refreshes_and_a_stale_request_stops_before_any_files() {
        let first = "a".repeat(40);
        let second = "b".repeat(40);
        let mut replies = listing(&first, "A.mp3", true);
        replies.extend(listing(&second, "A.wav", false));
        replies.push(Reply::json(200, &serde_json::json!({"sha":first}).to_string()));
        let server = serve(replies);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let (old, _) = fetch_catalog(&client, &server.base(), None).unwrap();
        assert_eq!(old["revision"], first);
        assert_eq!(old["fallback_reason"], serde_json::Value::Null);
        let (new, _) = fetch_catalog(&client, &server.base(), None).unwrap();
        assert_eq!(new["revision"], second);
        assert_eq!(new["voices"][0]["file"], "A.wav");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("A.wav"), "old").unwrap();
        let error = fetch_voice_at(dir.path(), "A", Some(&second), Some(card), &client, &server.base()).unwrap_err();
        assert_eq!(error, "refresh_catalog");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read(dir.path().join("A.wav")).unwrap(), b"old");
    }

    #[test]
    fn a_changed_mirror_supplies_both_files_and_legacy_downloads_need_no_card() {
        type Prepare = fn(&Path, &serde_json::Value, &str) -> Result<(), String>;
        let rev = "b".repeat(40);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let origin = serve(listing(&rev, "A.mp3", true));
        fetch_catalog(&client, &origin.base(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            let mut replies = listing(&rev, "A.mp3", true);
            replies.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
            replies.push(Reply::bytes(200, "text/plain", b"text".to_vec()));
            let mirror = serve(replies);
            fetch_voice_at(dir.path(), "A", None, None::<Prepare>, &client, &mirror.base()).unwrap();
            assert!(mirror.request(3).contains(&format!("/resolve/{rev}/A.mp3")));
            assert!(mirror.request(4).contains(&format!("/resolve/{rev}/A.txt")));
            assert_eq!(std::fs::read(dir.path().join("A.mp3")).unwrap(), b"new");
            assert_eq!(library::read_transcript(dir.path(), "A").as_deref(), Some("text"));
            assert!(!dir.path().join("A.json").exists());
        }
    }

    #[test]
    fn bad_tree_or_metadata_cannot_supply_a_voice() {
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let rev = "d".repeat(40);
        for file in ["A.json", "A.exe", "D:outside.mp3", "../A.wav", "A\\B.wav", "A"] {
            let server = serve(listing(&rev, file, false));
            assert!(fetch_catalog(&client, &server.base(), None).is_err(), "{file}");
        }
        for (tree, meta) in [
            (r#"[{"type":"file","path":"A.wav","size":"3"}]"#, r#"{"file":"A.wav"}"#),
            (r#"[{"type":"file","path":"A.wav","size":3,"lfs":{"size":3,"oid":"x"}}]"#, r#"{"file":"A.wav"}"#),
            (r#"[{"type":"file","path":"A.wav","size":3}]"#, r#"{"file":12}"#),
            (r#"[{"type":"file","path":"A.wav","size":3}]"#, r#"{"file":"A.wav"}
{"file":"A.wav"}"#),
        ] {
            let server = serve(vec![
                Reply::json(200, &serde_json::json!({"sha":rev}).to_string()),
                Reply::json(200, tree),
                Reply::json(200, meta),
            ]);
            assert!(fetch_catalog(&client, &server.base(), None).is_err(), "{tree}: {meta}");
        }
    }

    #[test]
    fn a_wrong_transcript_digest_blocks_the_whole_download() {
        let rev = "f".repeat(40);
        let mut replies = listing(&rev, "A.mp3", true);
        replies[1] = Reply::json(200, &serde_json::json!([
            {"type":"file", "path":"A.mp3", "size":3},
            {"type":"file", "path":"A.txt", "size":4, "lfs":{"size":4, "oid":"0".repeat(64)}}
        ]).to_string());
        replies.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
        replies.push(Reply::bytes(200, "text/plain", b"text".to_vec()));
        let server = serve(replies);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let error = fetch_voice_at(dir.path(), "A", None, Some(card), &client, &server.base()).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        for ext in ["mp3", "txt", "json"] {
            assert!(!dir.path().join(format!("A.{ext}")).exists());
        }
    }

    fn install_snapshot(client: &reqwest::blocking::Client, dir: &Path, revision: &str, file: &str, text: bool) {
        let mut replies = listing(revision, file, text);
        replies.push(Reply::bytes(200, "audio/mpeg", b"old".to_vec()));
        if text {
            replies.push(Reply::bytes(200, "text/plain", b"orig".to_vec()));
        }
        let server = serve(replies);
        fetch_voice_at(dir, "A", Some(revision), Some(card), client, &server.base()).unwrap();
    }

    #[test]
    fn swapping_the_installed_file_or_staged_text_during_card_preparation_aborts_publication() {
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let old = "a".repeat(40);
        let next = "b".repeat(40);
        install_snapshot(&client, dir, &old, "A.wav", true);
        let revision = library::voice_revision(dir, "A").unwrap();
        for live in [true, false] {
            let mut replies = listing(&next, "A.mp3", true);
            replies.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
            replies.push(Reply::bytes(200, "text/plain", b"text".to_vec()));
            let server = serve(replies);
            let result = fetch_voice_at(dir, "A", Some(&next), Some(|stage: &Path, entry: &serde_json::Value, rev: &str| {
                if live {
                    let path = dir.join("A.wav");
                    std::fs::rename(&path, dir.join("displaced")).unwrap();
                    std::fs::copy(dir.join("displaced"), &path).unwrap();
                } else {
                    std::fs::write(stage.join("A.txt"), b"mine").unwrap();
                }
                card(stage, entry, rev)
            }), &client, &server.base());
            assert!(result.is_err());
            assert_eq!(library::voice_revision(dir, "A").unwrap(), revision);
            assert!(!dir.join("A.mp3").exists());
        }
        install_snapshot(&client, dir, &next, "A.mp3", true);
        assert_ne!(library::voice_revision(dir, "A").unwrap(), revision);
    }

    #[test]
    fn only_an_unchanged_download_can_be_replaced() {
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let old = "a".repeat(40);
        let rev = "b".repeat(40);
        for edit in ["edit text", "remove text", "add text", "edit audio", "remove audio",
                     "edit card", "remove card", "missing receipt", "invalid receipt"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            let with_text = edit != "add text";
            install_snapshot(&client, path, &old, "A.wav", with_text);
            install_snapshot(&client, path, &old, "A.wav", with_text);
            let proof = path.join(library::WORK).join("A.snapshot");
            match edit {
                "edit text" | "add text" => library::write_transcript(path, "A", "mine").unwrap(),
                "remove text" => library::write_transcript(path, "A", "").unwrap(),
                "edit audio" => std::fs::write(path.join("A.wav"), "own").unwrap(),
                "remove audio" => std::fs::remove_file(path.join("A.wav")).unwrap(),
                "edit card" => {
                    let mut edited = library::read_card(path, "A").unwrap();
                    library::apply_patch(&mut edited, &serde_json::json!({"lang":"it", "gender":"male"})).unwrap();
                    library::write_card(path, "A", &edited).unwrap();
                }
                "remove card" => std::fs::remove_file(path.join("A.json")).unwrap(),
                "missing receipt" => std::fs::remove_file(&proof).unwrap(),
                "invalid receipt" => std::fs::write(&proof, "invalid").unwrap(),
                _ => unreachable!(),
            }
            library::write_words(path, "A", &[]).unwrap();
            let snapshot = || {
                ["A.wav", "A.txt", "A.json", "A.words.json", ".work/A.snapshot", "A.mp3"].map(|file| {
                    let p = path.join(file);
                    p.try_exists().unwrap().then(|| std::fs::read(p).unwrap())
                })
            };
            let before = snapshot();
            let mut replies = listing(&rev, "A.mp3", false);
            replies.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
            let server = serve(replies);
            let error = fetch_voice_at(path, "A", Some(&rev), Some(card), &client, &server.base()).unwrap_err();
            assert!(error.contains("refusing to replace"), "{edit}: {error}");
            assert_eq!(snapshot(), before, "{edit}");
        }
    }

    #[test]
    fn transcript_and_card_errors_leave_the_entire_previous_voice_in_place() {
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let old = "a".repeat(40);
        let rev = "b".repeat(40);
        install_snapshot(&client, dir.path(), &old, "A.mp3", true);
        std::fs::write(dir.path().join("A.words.json"), "[]").unwrap();
        let proof = dir.path().join(library::WORK).join("A.snapshot");
        let before = std::fs::read(&proof).unwrap();
        for fail_txt in [true, false] {
            let mut replies = listing(&rev, "A.mp3", true);
            if fail_txt {
                replies.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
                replies.push(Reply::bytes(200, "text/plain", b"too long".to_vec()));
            } else {
                assert_eq!(std::fs::read(dir.path().join(format!("A.mp3.{rev}.part"))).unwrap(), b"new");
                replies.push(Reply::bytes(200, "text/plain", b"text".to_vec()));
            }
            let server = serve(replies);
            let prepare = |stage: &Path, entry: &serde_json::Value, revision: &str| {
                assert!(!fail_txt);
                card(stage, entry, revision)?;
                Err("card failure".into())
            };
            let err = fetch_voice_at(dir.path(), "A", Some(&rev), Some(prepare), &client, &server.base()).unwrap_err();
            assert_eq!(err == "card failure", !fail_txt, "{err}");
            assert_eq!(std::fs::read(dir.path().join("A.mp3")).unwrap(), b"old");
            assert_eq!(std::fs::read(dir.path().join("A.txt")).unwrap(), b"orig");
            assert_eq!(std::fs::read(&proof).unwrap(), before);
            assert_eq!(std::fs::read(dir.path().join("A.words.json")).unwrap(), b"[]");
            assert_eq!(library::read_card(dir.path(), "A").unwrap().source_revision.as_deref(), Some(old.as_str()));
        }
    }

    #[test]
    fn a_writer_excludes_only_its_own_name_and_replaces_only_its_snapshot() {
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let rev = "e".repeat(40);
        install_snapshot(&client, path, &"f".repeat(40), "A.wav", true);
        std::fs::write(path.join("A.words.json"), "[]").unwrap();
        std::fs::create_dir(path.join(".originals")).unwrap();
        let protected = ["A.jpg", ".originals/A.wav", "A.extra.words.json", "A2.wav", "A.extra.mp3.part"];
        for file in protected {
            std::fs::write(path.join(file), "keep").unwrap();
        }
        let prepare = |stage: &Path, entry: &serde_json::Value, revision: &str| {
            let alias = if cfg!(windows) { "a" } else { "A" };
            let same = serve(listing(&rev, &format!("{alias}.mp3"), false));
            let err = fetch_voice_at(path, alias, None, Some(card), &client, &same.base()).unwrap_err();
            assert!(err.contains(".lock"), "{err}");
            let mut replies = listing(&rev, "A.other.wav", false);
            replies.push(Reply::bytes(200, "audio/wav", b"two".to_vec()));
            let other = serve(replies);
            fetch_voice_at(path, "A.other", None, Some(card), &client, &other.base())?;
            card(stage, entry, revision)
        };
        let mut replies = listing(&rev, "A.mp3", false);
        replies.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
        let server = serve(replies);
        fetch_voice_at(path, "A", None, Some(prepare), &client, &server.base()).unwrap();
        assert_eq!(library::audio_path(path, "A").unwrap(), path.join("A.mp3"));
        assert_eq!(std::fs::read(path.join("A.mp3")).unwrap(), b"new");
        assert_eq!(std::fs::read(path.join("A.other.wav")).unwrap(), b"two");
        assert_eq!(library::read_transcript(path, "A"), None);
        assert!(!path.join("A.words.json").exists());
        let mut repeat = listing(&rev, "A.mp3", false);
        repeat.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
        let server = serve(repeat);
        fetch_voice_at(path, "A", Some(&rev), Some(card), &client, &server.base()).unwrap();
        assert_eq!(library::read_card(path, "A").unwrap().source_revision, Some(rev));
        for file in protected {
            assert_eq!(std::fs::read(path.join(file)).unwrap(), b"keep");
        }
        let mut collision = listing(&"d".repeat(40), "A2.mp3", false);
        collision.push(Reply::bytes(200, "audio/mpeg", b"new".to_vec()));
        let server = serve(collision);
        assert!(fetch_voice_at(path, "A2", None, Some(card), &client, &server.base()).is_err());
        assert_eq!(std::fs::read(path.join("A2.wav")).unwrap(), b"keep");
        assert!(!path.join("A2.mp3").exists());
    }

    #[test]
    fn voice_downloads_are_pinned_to_a_commit() {
        // The urls of a process that has not asked HF yet use the pinned commit: no branch name, always a commit.
        for url in [VOICE_PACK_URL.to_string(), file_url(HF_API, "RU_Female_x.mp3", VOICES_REVISION)] {
            assert!(!url.contains("/resolve/main/"), "{url}");
            let rev = url.split("/resolve/").nth(1).and_then(|r| r.split('/').next()).unwrap_or_default();
            assert!(rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()), "{url}");
        }
        assert_eq!(VOICE_PACK_SHA256.len(), 64);
    }

    #[test]
    fn the_dataset_revision_is_the_commit_of_the_answer_never_the_name_of_a_branch() {
        let answer = serde_json::json!({ "id": "nerualdreming/russia_voices", "sha": "343e91b68909798d799133dadd00a016b2c0cd5d" });
        assert_eq!(revision_of(&answer).as_deref(), Some("343e91b68909798d799133dadd00a016b2c0cd5d"));
        assert_eq!(revision_of(&serde_json::json!({ "sha": "main" })), None);
        assert_eq!(revision_of(&serde_json::json!({ "sha": "343e91b" })), None);
        assert_eq!(revision_of(&serde_json::json!({})), None);
        // the pinned commit is the fallback when HF is not asked: it must be a commit, not a branch
        assert!(VOICES_REVISION.len() == 40 && VOICES_REVISION.bytes().all(|b| b.is_ascii_hexdigit()), "{VOICES_REVISION}");
        assert!(file_url(HF_API, "RU_Female_x.mp3", VOICES_REVISION).contains(VOICES_REVISION));
    }

    /// The catalog is built at the revision the API answers with, and the voice's audio and text are asked for
    /// by that same revision — the list, metadata.jsonl and the files are of one commit.
    #[test]
    fn the_catalog_and_the_download_share_the_revision_the_api_answered_with() {
        use dub_llm::test_http::{serve, Reply};
        let rev = "c".repeat(40);
        let info = serde_json::json!({"id": "nerualdreming/russia_voices", "sha": rev}).to_string();
        let tree = serde_json::json!([
            {"type":"file","size":11,"path":"RU_X.mp3"},
            {"type":"file","size":5,"path":"RU_X.txt"},
        ]).to_string();
        let meta = "{\"file\":\"RU_X.mp3\",\"name\":\"X\",\"gender\":\"female\",\"language\":\"ru\"}\n";
        let server = serve(vec![
            Reply::json(200, &info),
            Reply::json(200, &tree),
            Reply::bytes(200, "text/plain", meta.as_bytes().to_vec()),
            Reply::bytes(200, "audio/mpeg", b"voice bytes".to_vec()),
            Reply::bytes(200, "text/plain", b"words".to_vec()),
        ]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let base = server.base();
        let dir = tempfile::tempdir().unwrap();
        let prepare = |stage: &Path, voice: &serde_json::Value, revision: &str| {
            assert_eq!(revision, rev);
            assert_eq!(voice["name"], "RU_X");
            assert!(voice["url"].as_str().unwrap().contains(&format!("/resolve/{rev}/")), "{}", voice["url"]);
            assert!(stage.starts_with(dir.path()));
            assert!(library::list(dir.path()).0.is_empty());
            assert_eq!(library::read_transcript(stage, "RU_X").as_deref(), Some("words"));
            assert!(library::audio_path(stage, "RU_X").is_some());
            library::write_card(stage, "RU_X", &library::VoiceCard::default())
        };
        fetch_voice_at(dir.path(), "RU_X", Some(&rev), Some(prepare), &client, &base).unwrap();
        assert_eq!(library::read_card(dir.path(), "RU_X").unwrap().source_revision.as_deref(), Some(rev.as_str()));
        assert_eq!(std::fs::read(dir.path().join("RU_X.mp3")).unwrap(), b"voice bytes");
        assert_eq!(std::fs::read(dir.path().join("RU_X.txt")).unwrap(), b"words");
        for (i, tail) in [
            (0, "/api/datasets/nerualdreming/russia_voices".to_string()),
            (1, format!("/tree/{rev}?recursive=1")),
            (2, format!("/resolve/{rev}/metadata.jsonl")),
            (3, format!("/resolve/{rev}/RU_X.mp3")),
            (4, format!("/resolve/{rev}/RU_X.txt")),
        ] {
            let request = server.request(i);
            assert!(request.contains(&tail), "request {i} misses {tail}: {}", request.lines().next().unwrap_or(""));
        }
    }

    /// When the API does not answer the revision lookup, the pinned commit is used for the list, metadata and files;
    /// when the fallback fails too, its cause goes back with the error.
    #[test]
    fn the_pinned_commit_is_the_fallback_when_the_lookup_fails() {
        use dub_llm::test_http::{serve, Reply};
        let tree = serde_json::json!([{"type":"file","size":11,"path":"RU_Y.mp3"}]).to_string();
        let meta = "{\"file\":\"RU_Y.mp3\",\"name\":\"Y\"}\n";
        let server = serve(vec![
            Reply::json(500, "{\"error\":\"down\"}"),
            Reply::json(200, &tree),
            Reply::bytes(200, "text/plain", meta.as_bytes().to_vec()),
        ]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let (catalog, revision) = fetch_catalog(&client, &server.base(), None).unwrap();
        assert_eq!(revision, VOICES_REVISION);
        assert_eq!(catalog["revision"].as_str(), Some(VOICES_REVISION));
        assert_eq!(catalog["fallback_reason"], "revision_unavailable");
        assert!(catalog["voices"][0]["url"].as_str().unwrap().contains(VOICES_REVISION));
        assert!(server.request(1).contains(&format!("/tree/{VOICES_REVISION}?recursive=1")));
        assert!(server.request(2).contains(&format!("/resolve/{VOICES_REVISION}/metadata.jsonl")));

        let failing = serve(vec![Reply::json(500, "{}"), Reply::json(500, "{}")]);
        let err = fetch_catalog(&client, &failing.base(), None).unwrap_err();
        assert!(err.contains("the dataset revision was not read"), "{err}");
    }

    /// A part of the naming from before the revision was in it can never be resumed: it is dropped, not published.
    #[test]
    fn a_part_of_the_naming_before_revisions_is_dropped() {
        use dub_llm::test_http::{serve, Reply};
        let body = b"voice bytes!".to_vec();
        let server = serve(vec![Reply::bytes(200, "audio/mpeg", body.clone())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        // the old part has the file's length, so only its name keeps it from being published
        std::fs::write(dir.path().join("v.mp3.part"), b"old naming!").unwrap();
        fetch_checked(&client, &format!("{}/resolve/{}/v", server.base(), "b".repeat(40)), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert!(!dir.path().join("v.mp3.part").exists(), "the part of the earlier naming is dropped");
    }

    #[test]
    fn a_fetch_only_cleans_its_own_legacy_part() {
        use dub_llm::test_http::{serve, Reply};
        let server = serve(vec![Reply::bytes(200, "audio/mpeg", b"new".to_vec())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let rev = "e".repeat(40);
        std::fs::write(dir.path().join("a.mp3.part"), b"x").unwrap();
        std::fs::write(dir.path().join("a.other.mp3.part"), b"x").unwrap();
        std::fs::write(dir.path().join("_voice-pack.zip.part"), b"x").unwrap();
        std::fs::write(dir.path().join(format!("a.mp3.{rev}.part")), b"x").unwrap();
        std::fs::write(dir.path().join("c.mp3.pinned.part"), b"x").unwrap();
        std::fs::write(dir.path().join("d.txt"), b"x").unwrap();
        fetch_checked(&client, &file_url(&server.base(), "a.mp3", VOICES_REVISION), &dir.path().join("a.mp3"), 3, None, &|_| {}).unwrap();
        assert!(!dir.path().join("a.mp3.part").exists());
        assert!(dir.path().join("a.other.mp3.part").exists());
        assert!(dir.path().join("_voice-pack.zip.part").exists());
        assert!(dir.path().join(format!("a.mp3.{rev}.part")).exists());
        assert!(dir.path().join("c.mp3.pinned.part").exists());
        assert!(dir.path().join("d.txt").exists());
    }

    #[test]
    fn the_catalog_joins_metadata_with_the_file_list_and_follows_its_pages() {
        let items: Vec<serde_json::Value> = serde_json::from_str(r#"[
            {"type":"file","oid":"fd3a","size":6038690,"lfs":{"oid":"d4c4af1c2704a671f9352cd300b80bb92eee4d88b7642b84aa073009140cc710","size":6038690},"path":"RU_Female_abramova_oljga.mp3"},
            {"type":"file","oid":"517a","size":7928,"path":"RU_Female_abramova_oljga.txt"},
            {"type":"file","oid":"aa","size":10,"path":"EN_Male_no_lfs.wav"},
            {"type":"file","oid":"bb","size":5,"lfs":{"oid":"cc","size":5},"path":"RU_Child_x.mp3"}
        ]"#).unwrap();
        let meta = metadata_rows(concat!(
            "{\"file\":\"RU_Female_abramova_oljga.mp3\",\"name\":\"Ольга Абрамова\",\"gender\":\"female\",\"age_group\":\"adult\",\"language\":\"ru\",\"description\":\"диктор\",\"duration_s\":25.8,\"birth_year\":1970}\n",
            "{\"file\":\"EN_Male_no_lfs.wav\",\"name\":\"No Lfs\",\"gender\":\"male\",\"age_group\":\"adult\",\"language\":\"en\",\"duration_s\":9.0}\n",
            "{\"file\":\"RU_Child_x.mp3\",\"name\":\"Kid\",\"gender\":\"female\",\"age_group\":\"child\",\"language\":\"ru\",\"duration_s\":5.0}\n",
            "not json, skipped\n",
            "{\"file\":\"RU_Missing.mp3\",\"name\":\"Gone\",\"gender\":\"male\"}\n",
        ));
        let v = voices_of(&items, &meta, HF_API, VOICES_REVISION);
        let by = |name: &str| v.iter().find(|x| x["name"] == name).unwrap_or_else(|| panic!("{name} not in {v:?}"));
        assert_eq!(v.len(), 3, "a metadata row whose audio is not in the dataset is dropped: {v:?}");
        let a = by("RU_Female_abramova_oljga");
        assert_eq!((a["size"].as_u64(), a["txt_size"].as_u64(), a["gender"].as_str()), (Some(6038690), Some(7928), Some("female")));
        assert_eq!((a["displayName"].as_str(), a["age_group"].as_str(), a["language"].as_str(), a["duration_s"].as_f64(), a["birth_year"].as_i64()), (Some("Ольга Абрамова"), Some("adult"), Some("ru"), Some(25.8), Some(1970)));
        assert!(a["url"].as_str().unwrap().contains(VOICES_REVISION) && a["url"].as_str().unwrap().ends_with(".mp3"));
        // a wav without a SHA-256 is offered, checked by size, and keeps its extension in the url
        let w = by("EN_Male_no_lfs");
        assert_eq!((w["sha256"].clone(), w["txt_size"].clone(), w["file"].as_str()), (serde_json::Value::Null, serde_json::Value::Null, Some("EN_Male_no_lfs.wav")));
        assert_eq!(by("RU_Child_x")["txt_size"], serde_json::Value::Null);
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("link", "<https://huggingface.co/api/datasets/nerualdreming/russia_voices/tree/x?recursive=1&cursor=abc>; rel=\"next\"".parse().unwrap());
        let tree = "/api/datasets/nerualdreming/russia_voices/tree/x";
        let mirror = "http://127.0.0.1:9999";
        assert_eq!(next_page(&h, mirror, tree).unwrap(), Some(format!("{mirror}{tree}?recursive=1&cursor=abc")));
        assert!(next_page(&h, mirror, &format!("{tree}y")).is_err());
        assert_eq!(next_page(&reqwest::header::HeaderMap::new(), mirror, tree).unwrap(), None);
    }

    /// metadata.jsonl is read field by field: broken lines and objects without their audio file never reach the
    /// catalog, a field of a wrong type is absent for that field alone, and the exposed fields are normalized.
    #[test]
    fn metadata_jsonl_is_parsed_as_voice_rows_and_normalized_for_the_catalog() {
        let rows = metadata_rows(concat!(
            "{\"file\":\"RU_X.mp3\",\"name\":\"  Anna  \",\"gender\":\" Female \",\"age_group\":\" Adult \",\"language\":\"RU\",\"description\":\"  calm narrator  \",\"duration_s\":25.8,\"birth_year\":1970}\n",
            "{\"file\":\"RU_Y.mp3\",\"name\":123,\"gender\":\" Female \",\"age_group\":\" Adult \",\"language\":\"RU\",\"description\":false,\"duration_s\":\"25.8\",\"birth_year\":\"1970\"}\n",
            "not json, skipped\n",
            "{\"name\":\"missing file\"}\n",
            "[\"not\",\"an\",\"object\"]\n",
        ));
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].file.as_str(), rows[0].duration_s, rows[0].birth_year), ("RU_X.mp3", Some(25.8), Some(1970)));
        assert_eq!((rows[1].name.is_none(), rows[1].description.is_none(), rows[1].duration_s, rows[1].birth_year), (true, true, Some(25.8), Some(1970)));
        let items = ["RU_X.mp3", "RU_Y.mp3"].iter().map(|path| serde_json::json!({"type":"file","size":5,"lfs":{"oid":"aa","size":5},"path":path})).collect::<Vec<_>>();
        let v = voices_of(&items, &rows, HF_API, VOICES_REVISION);
        assert_eq!(v.len(), 2);
        let voice = v.iter().find(|x| x["name"] == "RU_X").unwrap();
        assert_eq!((voice["displayName"].as_str(), voice["gender"].as_str(), voice["age_group"].as_str(), voice["language"].as_str()), (Some("Anna"), Some("female"), Some("adult"), Some("ru")));
        assert_eq!((voice["description"].as_str(), voice["duration_s"].as_f64(), voice["birth_year"].as_u64()), (Some("calm narrator"), Some(25.8), Some(1970)));
        let tolerant = v.iter().find(|x| x["name"] == "RU_Y").unwrap();
        assert_eq!((tolerant["displayName"].as_str(), tolerant["description"].clone(), tolerant["duration_s"].as_f64(), tolerant["birth_year"].as_u64()), (Some("RU_Y"), serde_json::Value::Null, Some(25.8), Some(1970)));
    }

    #[test]
    fn the_catalog_filters_by_the_metadata_fields() {
        let meta = metadata_rows(concat!(
            "{\"file\":\"RU_Female_adult.mp3\",\"name\":\"Анна\",\"gender\":\"female\",\"age_group\":\"adult\",\"language\":\"ru\",\"description\":\"спокойный диктор\",\"duration_s\":30.0}\n",
            "{\"file\":\"RU_Female_child.mp3\",\"name\":\"Катя\",\"gender\":\"female\",\"age_group\":\"child\",\"language\":\"ru\",\"description\":\"ребёнок\",\"duration_s\":8.0}\n",
            "{\"file\":\"EN_Male_adult.mp3\",\"name\":\"John\",\"gender\":\"male\",\"age_group\":\"adult\",\"language\":\"en\",\"description\":\"narrator\",\"duration_s\":60.0}\n",
        ));
        let items: Vec<serde_json::Value> = ["RU_Female_adult", "RU_Female_child", "EN_Male_adult"]
            .iter()
            .map(|n| serde_json::json!({"type":"file","size":5,"lfs":{"oid":"aa","size":5},"path":format!("{n}.mp3")}))
            .collect();
        let all = voices_of(&items, &meta, HF_API, VOICES_REVISION);
        let names = |f: &CatalogFilter| filter_catalog(&all, f).iter().map(|v| v["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(&CatalogFilter { gender: Some("female".into()), age_group: Some("child".into()), language: Some("ru".into()), ..Default::default() }), ["RU_Female_child"]);
        assert_eq!(names(&CatalogFilter { min_duration: Some(10.0), ..Default::default() }), ["EN_Male_adult", "RU_Female_adult"]);
        assert_eq!(names(&CatalogFilter { query: Some("narrator".into()), ..Default::default() }), ["EN_Male_adult"]);
        assert_eq!(names(&CatalogFilter { query: Some("катя".into()), ..Default::default() }), ["RU_Female_child"]);
        assert_eq!(names(&CatalogFilter::default()).len(), 3);
    }

    #[test]
    fn a_download_is_checked_before_it_takes_its_name() {
        use dub_llm::test_http::{serve, Reply};
        use sha2::{Digest, Sha256};
        let _lang = crate::i18n::test_language("ru");
        let body = b"voice bytes".to_vec();
        let sha: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        let reply = || Reply::bytes(200, "audio/mpeg", body.clone());
        let server = serve(vec![reply(), reply(), reply(), reply(), reply()]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        let n = body.len() as u64;
        fetch_checked(&client, &format!("{}/v", server.base()), &dest, n, Some(&sha), &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        let other = dir.path().join("w.mp3");
        assert!(fetch_checked(&client, &format!("{}/v", server.base()), &other, n, Some(&"0".repeat(64)), &|_| {}).unwrap_err().contains("SHA-256"));
        let short = fetch_checked(&client, &format!("{}/v", server.base()), &other, n + 1, None, &|_| {}).unwrap_err();
        assert!(short.contains("закреплено"), "{short}");
        assert!(!other.exists(), "a file that failed its check never appears");
    }

    /// A download that broke off goes on from where it stopped: the part kept is asked for the rest.
    #[test]
    fn a_broken_download_goes_on_from_where_it_stopped() {
        use dub_llm::test_http::{serve, Reply};
        let body = b"voice bytes in two parts".to_vec();
        let server = serve(vec![Reply::bytes(206, "audio/mpeg", body[10..].to_vec())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        std::fs::write(dir.path().join("v.mp3.0123456789abcdef0123456789abcdef01234567.part"), &body[..10]).unwrap();
        fetch_checked(&client, &format!("{}/resolve/0123456789abcdef0123456789abcdef01234567/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    /// A part already whole on disk takes its name without asking the server anything.
    #[test]
    fn a_whole_part_takes_its_name_without_asking_again() {
        use dub_llm::test_http::serve;
        let body = b"voice bytes, all of them".to_vec();
        let server = serve(vec![]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        std::fs::write(dir.path().join("v.mp3.0123456789abcdef0123456789abcdef01234567.part"), &body).unwrap();
        fetch_checked(&client, &format!("{}/resolve/0123456789abcdef0123456789abcdef01234567/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    #[test]
    fn a_part_of_another_revision_is_not_taken_for_this_one() {
        use dub_llm::test_http::{serve, Reply};
        let body = b"new revision bytes".to_vec();
        let server = serve(vec![Reply::bytes(200, "audio/mpeg", body.clone())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        let old_rev = "a".repeat(40);
        let new_rev = "b".repeat(40);
        // the old part has the same length as the new file, so only the revision in its name keeps it from being published
        std::fs::write(dir.path().join(format!("v.mp3.{old_rev}.part")), b"old revision bytes").unwrap();
        fetch_checked(&client, &format!("{}/resolve/{new_rev}/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    /// A part longer than the file is another file's: it is dropped and the file downloaded anew, not given the name.
    #[test]
    fn a_part_longer_than_the_file_is_downloaded_anew() {
        use dub_llm::test_http::{serve, Reply};
        let body = b"the voice as it is now".to_vec();
        let server = serve(vec![Reply::bytes(200, "audio/mpeg", body.clone())]);
        let client = reqwest::blocking::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v.mp3");
        std::fs::write(dir.path().join("v.mp3.0123456789abcdef0123456789abcdef01234567.part"), b"an earlier and longer version of this voice").unwrap();
        fetch_checked(&client, &format!("{}/resolve/0123456789abcdef0123456789abcdef01234567/v", server.base()), &dest, body.len() as u64, None, &|_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }


    #[test]
    fn the_pack_lists_every_file_of_its_archive_with_size_and_hash() {
        let files = pack_files().unwrap();
        assert_eq!(files.len(), 100);
        assert!(files.iter().all(|(name, size, sha)| !name.is_empty() && *size > 0 && sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())));
        let names: std::collections::HashSet<_> = files.iter().map(|f| f.0).collect();
        assert_eq!(names.len(), files.len());
    }
}
